//! Note graph in logical pixels. The window drives one simulation step per
//! visible animation tick. A settled graph only repaints in response to input.
mod positions;
use crate::draw::{Canvas, Rect, Theme};
use crate::icons::{self, Icon};
use std::collections::{HashMap, HashSet};

// A link stores two indices, never two copies of a path. Keep vault order,
// followed by unresolved names in first-mention order, for stable seeding.
#[derive(Default, PartialEq)]
pub struct Topology {
    paths: Vec<String>,
    edges: Vec<(usize, usize)>,
}

impl Topology {
    pub fn read(paths: &[String], index: &crate::links::Index, shared: bool) -> Self {
        let known: HashMap<_, _> = paths
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_str(), i))
            .collect();
        let mut result = Self {
            paths: paths.to_vec(),
            edges: Vec::new(),
        };
        let mut missing = HashMap::new();
        index.visit_edges(|from, to| {
            let Some(&a) = known.get(from) else { return };
            let b = if let Some(&i) = known.get(to) {
                i
            } else if shared {
                return;
            } else if let Some(&i) = missing.get(to) {
                i
            } else {
                let i = result.paths.len();
                result.paths.push(to.to_owned());
                missing.insert(to.to_owned(), i);
                i
            };
            result.edges.push((a, b));
        });
        result
    }
}

fn name(path: &str) -> &str {
    let s = path.strip_prefix('?').unwrap_or(path);
    match s.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case("md") => stem,
        _ => s,
    }
}

fn title(path: &str) -> &str {
    name(path).rsplit('/').next().unwrap_or_default()
}

#[derive(Clone, Copy, Default, Debug)]
struct Point {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    pinned: bool,
}

impl Point {
    fn seed(i: usize) -> Self {
        let r = 42.0 * (i as f64).sqrt();
        let (sin, cos) = (i as f64 * 2.4).sin_cos();
        Self {
            x: r * cos,
            y: r * sin,
            ..Self::default()
        }
    }
}

struct Node {
    path: String,
    label: String,
    neighbors: Vec<usize>,
    label_width: [f32; 3],
}

impl Node {
    fn radius(&self, scale: f32) -> f32 {
        ((4.2 + (self.neighbors.len() as f32).sqrt() * 1.45) * scale).clamp(1.5, 16.0)
    }
}

struct Spring {
    a: usize,
    b: usize,
    bias: f64,
}

// The force constants, cooling schedule and quadrant order match the previous
// d3-force layout. A preorder array stores whole subtrees contiguously so each
// traversal can skip distant groups without recursion or a separate stack.
#[derive(Clone, Copy, Default)]
struct Cell {
    x: f64,
    y: f64,
    mass: f64,
    threshold: f64,
    end: usize,
    single: Option<usize>,
}

#[derive(Default)]
struct Tree {
    cells: Vec<Cell>,
    order: Vec<usize>,
}

fn partition(ids: &mut [usize], lower: impl Fn(usize) -> bool) -> usize {
    let mut split = 0;
    for i in 0..ids.len() {
        if lower(ids[i]) {
            ids.swap(split, i);
            split += 1;
        }
    }
    split
}

impl Tree {
    fn build(&mut self, points: &[Point]) {
        self.cells.clear();
        self.order.clear();
        self.order.extend(0..points.len());
        if points.is_empty() {
            return;
        }
        let (min_x, min_y, max_x, max_y) = bounds(points);
        let x = min_x.floor();
        let y = min_y.floor();
        let mut size = 1.0;
        while x + size <= max_x || y + size <= max_y {
            size *= 2.0;
        }
        Self::group(&mut self.cells, points, &mut self.order, x, y, size, 0);
    }

    fn group(
        cells: &mut Vec<Cell>,
        points: &[Point],
        ids: &mut [usize],
        x: f64,
        y: f64,
        size: f64,
        depth: u8,
    ) -> Cell {
        let index = cells.len();
        let first = points[ids[0]];
        // Coincident pinned points are legal. Keep them together, and bound
        // subdivision even when coordinates differ below floating precision.
        if ids.len() == 1
            || depth >= 40
            || ids
                .iter()
                .all(|&i| points[i].x == first.x && points[i].y == first.y)
        {
            let cell = Cell {
                x: first.x,
                y: first.y,
                mass: 530.0 * ids.len() as f64,
                threshold: 0.0,
                end: index + 1,
                single: (ids.len() == 1).then_some(ids[0]),
            };
            cells.push(cell);
            return cell;
        }
        cells.push(Cell::default());
        let h = size * 0.5;
        let split = partition(ids, |i| points[i].y < y + h);
        let (north, south) = ids.split_at_mut(split);
        let mut parent = Cell {
            threshold: size * size / 0.81,
            ..Cell::default()
        };
        for (row, top) in [(north, y), (south, y + h)] {
            let split = partition(row, |i| points[i].x < x + h);
            let (west, east) = row.split_at_mut(split);
            for (q, left) in [(west, x), (east, x + h)] {
                if q.is_empty() {
                    continue;
                }
                let child = Self::group(cells, points, q, left, top, h, depth + 1);
                parent.mass += child.mass;
                parent.x += child.mass * child.x;
                parent.y += child.mass * child.y;
            }
        }
        parent.x /= parent.mass;
        parent.y /= parent.mass;
        parent.end = cells.len();
        cells[index] = parent;
        parent
    }

    fn repel(&self, i: usize, p: &mut Point, alpha: f64) {
        let mut cell = 0;
        while cell < self.cells.len() {
            let q = &self.cells[cell];
            let mut dx = q.x - p.x;
            let mut dy = q.y - p.y;
            let mut d2 = dx * dx + dy * dy;
            if q.threshold > 0.0 && d2 <= q.threshold {
                cell += 1;
                continue;
            }
            cell = q.end;
            if d2 >= 520.0 * 520.0 || q.single == Some(i) {
                continue;
            }
            // A drag can deliberately stack nodes. Resolve zero separation in
            // a stable direction, with no self-force from the stacked point.
            let mut mass = q.mass;
            if d2 == 0.0 {
                (dy, dx) = (i as f64 * 2.4).sin_cos();
                d2 = 1.0;
                mass -= 530.0;
            }
            if d2 < 1.0 {
                d2 = d2.sqrt();
            }
            p.vx -= dx * mass * alpha / d2;
            p.vy -= dy * mass * alpha / d2;
        }
    }
}

fn bounds(points: &[Point]) -> (f64, f64, f64, f64) {
    let first = points[0];
    let (mut left, mut top, mut right, mut bottom) = (first.x, first.y, first.x, first.y);
    for p in &points[1..] {
        left = left.min(p.x);
        top = top.min(p.y);
        right = right.max(p.x);
        bottom = bottom.max(p.y);
    }
    (left, top, right, bottom)
}

#[derive(Default)]
struct Layout {
    points: Vec<Point>,
    springs: Vec<Spring>,
    tree: Tree,
    alpha: f64,
}

impl Layout {
    fn restart(&mut self, pairs: &[(usize, usize)], cold: bool) {
        self.springs.clear();
        if self.points.len() < 2 {
            self.alpha = 0.0;
            self.springs = Vec::new();
            self.tree = Tree::default();
            return;
        }
        self.springs.reserve(pairs.len());
        let mut degree = vec![0; self.points.len()];
        for &(a, b) in pairs {
            if a != b {
                degree[a] += 1;
                degree[b] += 1;
            }
        }
        for &(a, b) in pairs {
            if a != b {
                self.springs.push(Spring {
                    a,
                    b,
                    bias: degree[a] as f64 / (degree[a] + degree[b]) as f64,
                });
            }
        }
        for p in &mut self.points {
            p.vx = 0.0;
            p.vy = 0.0;
        }
        self.alpha = if cold { 1.0 } else { 0.23 };
    }

    fn step(&mut self) {
        if self.alpha == 0.0 {
            return;
        }
        self.alpha += (0.0 - self.alpha) * 0.074;
        let alpha = self.alpha;
        let pts = &mut self.points;
        for &Spring { a, b, bias } in &self.springs {
            let from = pts[a];
            let to = pts[b];
            let dx = to.x + to.vx - from.x - from.vx;
            let dy = to.y + to.vy - from.y - from.vy;
            let d = (dx * dx + dy * dy).sqrt();
            if d < 1e-10 {
                continue;
            }
            let k = (d - 106.0) / d * alpha * 0.44;
            pts[b].vx -= dx * k * bias;
            pts[b].vy -= dy * k * bias;
            pts[a].vx += dx * k * (1.0 - bias);
            pts[a].vy += dy * k * (1.0 - bias);
        }
        self.tree.build(pts);
        for (i, p) in pts.iter_mut().enumerate() {
            if p.pinned {
                p.vx = 0.0;
                p.vy = 0.0;
                continue;
            }
            self.tree.repel(i, p, alpha);
            p.vx = (p.vx - p.x * 0.033 * alpha) * 0.6;
            p.vy = (p.vy - p.y * 0.033 * alpha) * 0.6;
            p.x += p.vx;
            p.y += p.vy;
        }
        if self.alpha < 0.004 {
            self.alpha = 0.0;
            self.tree = Tree::default();
            self.springs = Vec::new();
        }
    }
}

#[derive(Clone, Copy)]
struct View {
    area: Rect,
    cx: f64,
    cy: f64,
    zoom: f64,
    fitting: bool,
}
impl Default for View {
    fn default() -> Self {
        Self {
            area: Rect::default(),
            cx: 0.0,
            cy: 0.0,
            zoom: 1.0,
            fitting: true,
        }
    }
}
impl View {
    fn fit(&mut self, points: &[Point]) {
        if !self.fitting || points.is_empty() || self.area.w <= 0.0 || self.area.h <= 0.0 {
            return;
        }
        let (l, t, r, b) = bounds(points);
        self.cx = (l + r) * 0.5;
        self.cy = (t + b) * 0.5;
        let zx = (self.area.w - 132.0).max(40.0) as f64 / (r - l).max(1.0);
        let zy = (self.area.h - 106.0).max(40.0) as f64 / (b - t).max(1.0);
        self.zoom = 1.65_f64.min(zx).min(zy);
    }
    fn center(self) -> (f32, f32) {
        (
            self.area.x + self.area.w * 0.5,
            self.area.y + self.area.h * 0.5,
        )
    }
    fn screen(self, p: &Point) -> (f32, f32) {
        let (x, y) = self.center();
        (
            x + ((p.x - self.cx) * self.zoom) as f32,
            y + ((p.y - self.cy) * self.zoom) as f32,
        )
    }
    fn world(self, x: f32, y: f32) -> (f64, f64) {
        let (u, v) = self.center();
        (
            self.cx + (x - u) as f64 / self.zoom,
            self.cy + (y - v) as f64 / self.zoom,
        )
    }
    fn scale(&mut self, x: f32, y: f32, factor: f64) {
        let (before_x, before_y) = self.world(x, y);
        self.fitting = false;
        self.zoom = (self.zoom * factor).clamp(self.zoom.min(0.025), 6.0);
        let (after_x, after_y) = self.world(x, y);
        self.cx += before_x - after_x;
        self.cy += before_y - after_y;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Global,
    Local,
    Filter,
    Clear,
    Fit,
    New,
    Link,
    Labels,
}

#[derive(Debug, PartialEq, Eq)]
pub enum GraphAction {
    Open(String),
    New,
    Link(String, String),
}

#[derive(Default)]
enum Linking {
    #[default]
    Off,
    Source,
    Destination(String),
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Labels {
    #[default]
    Auto,
    More,
    Focus,
}

#[derive(Default)]
struct Toolbar {
    global: Rect,
    local: Rect,
    filter: Rect,
    fit: Rect,
    new: Rect,
    link: Rect,
    labels: Rect,
}

impl Toolbar {
    fn arrange(&mut self, r: Rect) -> Rect {
        *self = Self::default();
        // At extreme split positions leave room for the graph itself. Do
        // not draw partial controls or leave stale hit regions behind.
        if r.w < 118. || r.h < 125. {
            return r;
        }
        let left = r.x + 10.;
        let right = r.x + r.w - 10.;
        let y = r.y + 6.;
        self.global = Rect::new(left, y, 52., 28.);
        self.local = Rect::new(left + 52., y, 46., 28.);
        let wide = r.w >= 500.;
        let actions_y = if wide { y } else { y + 36. };
        let actions_x = if wide { left + 110. } else { left };
        let actions_w = if r.w >= 284. {
            95.
        } else if r.w >= 218. {
            76.
        } else {
            28.
        };
        self.new = Rect::new(actions_x, actions_y, actions_w, 28.);
        self.link = Rect::new(actions_x + actions_w + 6., actions_y, actions_w, 28.);
        self.labels = Rect::new(self.link.x + actions_w + 6., actions_y, 28., 28.);
        let fit_top = r.w >= 156.;
        self.fit = if fit_top {
            Rect::new(right - 28., y, 28., 28.)
        } else {
            Rect::new(right - 28., y + 72., 28., 28.)
        };
        let filter_top = r.w >= 246.;
        let field_right = if filter_top || !fit_top {
            self.fit.x - 6.
        } else {
            right
        };
        let field_left = if wide {
            self.labels.x + 36.
        } else if filter_top {
            left + 108.
        } else {
            left
        };
        let w = (field_right - field_left).min(162.);
        self.filter = Rect::new(
            field_right - w,
            if filter_top { y } else { y + 72. },
            w,
            28.,
        );
        let h = self.filter.y.max(actions_y) + 34. - r.y;
        Rect::new(r.x, r.y + h, r.w, (r.h - h).max(0.0))
    }

    fn at(&self, x: f32, y: f32, clear: bool) -> Option<Tool> {
        if self.global.contains(x, y) {
            Some(Tool::Global)
        } else if self.local.contains(x, y) {
            Some(Tool::Local)
        } else if self.fit.contains(x, y) {
            Some(Tool::Fit)
        } else if self.new.contains(x, y) {
            Some(Tool::New)
        } else if self.link.contains(x, y) {
            Some(Tool::Link)
        } else if self.labels.contains(x, y) {
            Some(Tool::Labels)
        } else if self.filter.contains(x, y) {
            if clear && x >= self.filter.x + self.filter.w - 18.0 {
                Some(Tool::Clear)
            } else {
                Some(Tool::Filter)
            }
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Filter {
    text: String,
    caret: usize,
    anchor: usize,
    focused: bool,
    selecting: bool,
    origin: f32,
    stops: Vec<(usize, f32)>,
}

impl Filter {
    fn range(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
    fn replace(&mut self, s: &str) {
        let range = self.range();
        self.caret = range.start + s.len();
        self.anchor = self.caret;
        self.text.replace_range(range, s);
        self.stops.clear();
    }

    fn hit(&self, x: f32) -> usize {
        let local = x - self.origin;
        for pair in self.stops.windows(2) {
            if local < (pair[0].1 + pair[1].1) * 0.5 {
                return pair[0].0;
            }
        }
        self.text.len()
    }

    fn key(&mut self, key: u32, ctrl: bool, shift: bool) -> bool {
        let range = self.range();
        let previous = self.text[..self.caret]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        let next = self.text[self.caret..]
            .chars()
            .next()
            .map_or(self.text.len(), |c| self.caret + c.len_utf8());
        match key {
            0x41 if ctrl => {
                self.anchor = 0;
                self.caret = self.text.len();
                return false;
            }
            0x08 | 0x2e | 0x58 if key != 0x58 || ctrl => {
                if range.is_empty() {
                    self.anchor = match (key, ctrl) {
                        (0x08, true) => 0,
                        (0x08, false) => previous,
                        (0x2e, true) => self.text.len(),
                        (0x2e, false) => next,
                        _ => return false,
                    };
                }
                self.replace("");
                return true;
            }
            0x24 => self.caret = 0,
            0x23 => self.caret = self.text.len(),
            0x25 => {
                self.caret = if ctrl {
                    0
                } else if !shift && !range.is_empty() {
                    range.start
                } else {
                    previous
                }
            }
            0x27 => {
                self.caret = if ctrl {
                    self.text.len()
                } else if !shift && !range.is_empty() {
                    range.end
                } else {
                    next
                }
            }
            _ => return false,
        }
        if !shift {
            self.anchor = self.caret;
        }
        false
    }
}

struct Drag {
    index: Option<usize>,
    x: f32,
    y: f32,
    moved: bool,
}

#[derive(Default)]
pub struct Graph {
    saved: positions::Store,
    topology: Topology,
    active: String,
    local: bool,
    filter: Filter,
    tools: Toolbar,
    header_insets: (f32, f32),
    hot: Option<Tool>,
    can_create: bool,
    can_link: bool,
    new_pressed: bool,
    linking: Linking,
    pointer: Option<(f32, f32)>,
    labels: Labels,
    view: View,
    view_before_update: Option<View>,
    nodes: Vec<Node>,
    pairs: Vec<(usize, usize)>,
    layout: Layout,
    hidden: HashMap<String, Point>,
    focus: Option<usize>,
    hover: Option<usize>,
    drag: Option<Drag>,
    keyboard: bool,
    summary: String,
}

impl Graph {
    pub fn header(&mut self, left: f32, right: f32) {
        self.header_insets = (left, right);
    }

    fn arrange(&mut self, r: Rect) -> Rect {
        let (left, right) = self.header_insets;
        let tools = Rect::new(r.x + left, r.y, (r.w - left - right).max(0.), r.h);
        let area = self.tools.arrange(tools);
        // On very narrow panes, hide the controls but reserve the header
        // wherever the app still draws a title or a split-view button.
        let top = if left + right > 0. {
            area.y.max(r.y + r.h.min(40.))
        } else {
            area.y
        };
        Rect::new(r.x, top, r.w, (r.y + r.h - top).max(0.))
    }

    pub fn permissions(&mut self, can_create: bool, can_link: bool) {
        self.can_create = can_create;
        self.can_link = can_link;
        if !can_link && self.linking() {
            self.stop_link();
        }
        if !can_create {
            self.new_pressed = false;
        }
    }

    pub fn update(&mut self, next: Option<Topology>, active: &str) {
        let structure = next.is_some_and(|topology| {
            if topology == self.topology {
                return false;
            }
            if topology.paths.is_empty() {
                self.stop_link();
            } else if matches!(&self.linking, Linking::Destination(path) if !topology.paths.contains(path)) {
                self.linking = Linking::Source;
            }
            self.view_before_update = Some(self.view);
            self.topology = topology;
            true
        });
        let changed = self.active != active;
        if !structure && !changed {
            return;
        }
        self.active.clear();
        self.active.push_str(active);
        let local = self.local;
        if active.is_empty() {
            self.local = false;
        }
        if structure || local {
            self.rebuild(local && changed);
        } else {
            self.focus = self.nodes.iter().position(|n| n.path == active);
        }
    }

    fn rebuild(&mut self, reset: bool) {
        self.saved.load();
        // Preserve coordinates, including user pins, when filtering or changing scope.
        for (node, point) in self.nodes.drain(..).zip(self.layout.points.drain(..)) {
            self.hidden.insert(node.path, point);
        }
        let paths = &self.topology.paths;
        let cold = self.hidden.is_empty() || !paths.iter().any(|p| self.hidden.contains_key(p));
        let mut neighborhood = vec![!self.local; paths.len()];
        if self.local {
            if let Some(active) = paths.iter().position(|p| p == &self.active) {
                neighborhood[active] = true;
                for &(a, b) in &self.topology.edges {
                    if a == active {
                        neighborhood[b] = true;
                    }
                    if b == active {
                        neighborhood[a] = true;
                    }
                }
            }
        }
        let query = self.filter.text.trim().to_lowercase();
        let mut titles = HashMap::<&str, usize>::new();
        for (i, p) in paths.iter().enumerate() {
            neighborhood[i] &= query.is_empty() || name(p).to_lowercase().contains(&query);
            if neighborhood[i] {
                *titles.entry(title(p)).or_default() += 1;
            }
        }
        self.focus = None;
        let mut ids = vec![None; paths.len()];
        for (id, p) in paths.iter().enumerate() {
            if !neighborhood[id] {
                continue;
            }
            let i = self.nodes.len();
            ids[id] = Some(i);
            if p == &self.active {
                self.focus = Some(i);
            }
            let short = title(p);
            let label = if titles[short] > 1 { name(p) } else { short };
            let label = if label.chars().count() > 25 {
                label.chars().take(24).chain(['…']).collect()
            } else {
                label.to_owned()
            };
            self.nodes.push(Node {
                path: p.to_owned(),
                label,
                neighbors: Vec::new(),
                label_width: [0.; 3],
            });
            self.layout.points.push(
                self.hidden
                    .remove(p)
                    .or_else(|| self.saved.point(p))
                    .unwrap_or_else(|| Point::seed(i)),
            );
        }
        if !self.hidden.is_empty() {
            let present: HashSet<_> = paths.iter().collect();
            self.hidden.retain(|p, _| present.contains(p));
        }
        self.pairs.clear();
        let mut seen = HashSet::new();
        for &(a, b) in &self.topology.edges {
            let (Some(i), Some(j)) = (ids[a], ids[b]) else {
                continue;
            };
            if !seen.insert((i.min(j), i.max(j))) {
                continue;
            }
            self.pairs.push((i, j));
            self.nodes[i].neighbors.push(j);
            if i != j {
                self.nodes[j].neighbors.push(i);
            }
        }
        for n in &mut self.nodes {
            n.neighbors.sort_unstable();
        }
        self.hover = None;
        self.drag = None;
        self.summary = format!(
            "{} node{} · {} link{}",
            self.nodes.len(),
            if self.nodes.len() == 1 { "" } else { "s" },
            self.pairs.len(),
            if self.pairs.len() == 1 { "" } else { "s" }
        );
        self.view.fitting |= reset || cold;
        if reset || cold {
            self.restore_camera();
        }
        self.view.fit(&self.layout.points);
        self.layout.restart(&self.pairs, cold || reset);
    }

    pub fn moving(&self) -> bool {
        self.layout.alpha > 0.0
    }
    pub fn counts(&self) -> (usize, usize) {
        (self.nodes.len(), self.pairs.len())
    }
    pub fn tick(&mut self) {
        if !self.moving() {
            return;
        }
        self.layout.step();
        self.view.fit(&self.layout.points);
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        if !self.view.area.contains(x, y) {
            return None;
        }
        let mut best = f32::INFINITY;
        let mut target = None;
        let scale = (self.view.zoom as f32).powf(0.65);
        for (i, p) in self.layout.points.iter().enumerate() {
            let (px, py) = self.view.screen(p);
            let dx = px - x;
            let dy = py - y;
            let d = dx * dx + dy * dy;
            if d < best && d < 361.0 {
                let r = (self.nodes[i].radius(scale) + 3.0).max(8.0);
                if d < r * r {
                    best = d;
                    target = Some(i);
                }
            }
        }
        target
    }

    fn tool(&self, x: f32, y: f32) -> Option<Tool> {
        self.tools
            .at(x, y, !self.filter.text.is_empty())
            .filter(|t| match t {
                Tool::Local => !self.active.is_empty(),
                Tool::New => self.can_create,
                Tool::Link => self.can_link,
                _ => true,
            })
    }
    pub fn cursor_hand(&self, x: f32, y: f32) -> bool {
        self.tool(x, y).is_some_and(|t| t != Tool::Filter) || self.hit(x, y).is_some()
    }
    pub fn hint(&self, x: f32, y: f32) -> Option<&'static str> {
        match self.tools.at(x, y, !self.filter.text.is_empty())? {
            Tool::Global => Some("Show all notes"),
            Tool::Local => Some("Show the active note and its direct connections"),
            Tool::Fit => Some("Fit graph · Home"),
            Tool::Clear => Some("Clear filter"),
            Tool::Filter => None,
            Tool::New if self.can_create => Some("Create a note · Double-click empty space"),
            Tool::New => Some("This workspace does not allow new notes"),
            Tool::Link if !self.can_link && self.can_create && self.nodes.len() < 2 => {
                Some("Create a second note to link them")
            }
            Tool::Link if !self.can_link => Some("Linking is unavailable in this workspace"),
            Tool::Link if self.linking() => Some("Stop linking · Esc"),
            Tool::Link => Some("Click two notes or drag between them to add a link"),
            Tool::Labels => Some(match self.labels {
                Labels::Auto => "Labels: automatic · Click for more",
                Labels::More => "Labels: more · Click for focus only",
                Labels::Focus => "Labels: focus only · Click for automatic",
            }),
        }
    }

    pub fn fit(&mut self) {
        self.clear_camera();
        self.view.fitting = true;
        self.view.fit(&self.layout.points);
        self.hover = None;
    }
    pub fn filtering(&self) -> bool {
        self.filter.focused
    }
    pub fn selected_text(&self) -> String {
        self.filter.text[self.filter.range()].to_owned()
    }
    pub fn blur(&mut self) {
        self.new_pressed = false;
        self.pointer = None;
        self.filter.focused = false;
        self.filter.selecting = false;
        self.drag = None;
        self.hot = None;
        self.hover = None;
        self.keyboard = false;
    }
    pub fn linking(&self) -> bool {
        !matches!(self.linking, Linking::Off)
    }

    pub fn start_link(&mut self, path: &str) {
        if !self.can_link
            || path.starts_with('?')
            || (!path.is_empty() && !self.topology.paths.iter().any(|p| p == path))
        {
            return;
        }
        self.blur();
        self.linking = if path.is_empty() {
            Linking::Source
        } else {
            self.reveal_all();
            Linking::Destination(path.to_owned())
        };
    }

    pub fn stop_link(&mut self) {
        self.linking = Linking::Off;
        self.drag = None;
        self.new_pressed = false;
        self.hover = None;
    }

    /// None is outside the canvas. An empty path denotes its background.
    pub fn context(&self, x: f32, y: f32) -> Option<String> {
        self.view.area.contains(x, y).then(|| {
            self.hit(x, y)
                .map(|i| self.nodes[i].path.clone())
                .unwrap_or_default()
        })
    }

    /// Called immediately after adding a note to the graph. Ignore any
    /// automatic fit caused by the new seed so existing pins stay in place.
    pub fn place(&mut self, path: &str, x: f32, y: f32) {
        if !self.can_create
            || path.starts_with('?')
            || !self.view.area.contains(x, y)
            || !self.topology.paths.iter().any(|p| p == path)
        {
            return;
        }
        let camera = self.view_before_update.take().unwrap_or(self.view);
        self.reveal_all();
        let Some(i) = self.nodes.iter().position(|n| n.path == path) else {
            return;
        };
        self.view = View {
            area: self.view.area,
            fitting: false,
            ..camera
        };
        let (x, y) = self.view.world(x, y);
        self.layout.points[i] = Point {
            x,
            y,
            pinned: true,
            ..Point::default()
        };
        self.remember_view(Some(i));
        self.focus = Some(i);
        self.hover = None;
        self.pointer = None;
        self.filter.focused = false;
        self.filter.selecting = false;
    }

    // After choosing a source by search, expose all possible destinations.
    // After an edit both endpoints should be visible in the same view.
    fn reveal_all(&mut self) {
        if self.local || !self.filter.text.is_empty() {
            self.local = false;
            self.filter = Filter::default();
            self.rebuild(true);
        }
    }

    fn choose(&mut self, i: usize) -> Option<GraphAction> {
        let path = &self.nodes[i].path;
        match &self.linking {
            Linking::Off => return Some(GraphAction::Open(path.clone())),
            _ if !self.can_link || path.starts_with('?') => return None,
            Linking::Source => {
                self.linking = Linking::Destination(path.clone());
                self.reveal_all();
            }
            Linking::Destination(from) if from == path => self.linking = Linking::Source,
            Linking::Destination(from) => {
                let action = GraphAction::Link(from.clone(), path.clone());
                self.linking = Linking::Source;
                self.reveal_all();
                return Some(action);
            }
        }
        None
    }

    pub fn press(&mut self, x: f32, y: f32, double: bool) {
        self.keyboard = false;
        self.filter.focused = false;
        self.filter.selecting = false;
        self.hot = self.tool(x, y);
        self.hover = self.hit(x, y);
        self.drag = None;
        self.pointer = Some((x, y));
        self.new_pressed = false;
        match self.hot {
            Some(Tool::New) if !double => self.new_pressed = true,
            Some(Tool::New) => {}
            Some(Tool::Link) => {
                if self.linking() {
                    self.stop_link();
                } else {
                    self.linking = Linking::Source;
                }
            }
            Some(Tool::Labels) => {
                self.labels = match self.labels {
                    Labels::Auto => Labels::More,
                    Labels::More => Labels::Focus,
                    Labels::Focus => Labels::Auto,
                };
            }
            Some(Tool::Global | Tool::Local) => {
                self.local = self.hot == Some(Tool::Local);
                self.rebuild(true);
            }
            Some(Tool::Fit) => self.fit(),
            Some(Tool::Filter) => {
                self.filter.focused = true;
                self.filter.selecting = true;
                self.filter.caret = self.filter.hit(x);
                self.filter.anchor = self.filter.caret;
            }
            Some(Tool::Clear) => {
                self.filter = Filter {
                    focused: true,
                    ..Filter::default()
                };
                self.rebuild(true);
            }
            None if self.view.area.contains(x, y) => {
                self.new_pressed =
                    double && self.can_create && self.hover.is_none() && !self.linking();
                self.drag = Some(Drag {
                    index: self.hover,
                    x,
                    y,
                    moved: false,
                });
            }
            None => {}
        }
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) -> bool {
        self.pointer = Some((x, y));
        if self.filter.selecting {
            let next = self.filter.hit(x);
            let moved = next != self.filter.caret;
            self.filter.caret = next;
            return moved;
        }
        let linking = self.linking();
        if let Some(d) = &mut self.drag {
            if !d.moved && (x - d.x).hypot(y - d.y) < 4.0 {
                return false;
            }
            d.moved = true;
            if let Some(i) = d.index.filter(|_| linking) {
                // An explicit drag picks its own source, even after a
                // different note was selected with the first click.
                if !self.nodes[i].path.starts_with('?') {
                    self.linking = Linking::Source;
                }
                self.hover = self.hit(x, y);
                return true;
            }
            self.view.fitting = false;
            if let Some(i) = d.index {
                let (px, py) = self.view.world(x, y);
                self.layout.points[i] = Point {
                    x: px,
                    y: py,
                    pinned: true,
                    ..Point::default()
                };
            } else {
                self.view.cx += (d.x - x) as f64 / self.view.zoom;
                self.view.cy += (d.y - y) as f64 / self.view.zoom;
            }
            self.hover = d.index;
            d.x = x;
            d.y = y;
            let index = d.index;
            self.remember_view(index);
            return true;
        }
        let hot = self.tool(x, y);
        let hit = self.hit(x, y);
        let changed =
            self.hot != hot || self.hover != hit || matches!(self.linking, Linking::Destination(_));
        self.hot = hot;
        self.hover = hit;
        changed
    }

    pub fn up(&mut self, x: f32, y: f32) -> Option<GraphAction> {
        self.filter.selecting = false;
        let new = std::mem::take(&mut self.new_pressed);
        if new && self.can_create {
            let clicked = self.drag.take().map_or_else(
                || self.tool(x, y) == Some(Tool::New),
                |d| !d.moved && (x - d.x).hypot(y - d.y) < 4. && self.view.area.contains(x, y),
            );
            if clicked {
                self.linking = Linking::Off;
                self.reveal_all();
                self.view.fitting = true;
                return Some(GraphAction::New);
            }
            return None;
        }
        let d = self.drag.take()?;
        self.hover = self.hit(x, y);
        if d.moved || (x - d.x).hypot(y - d.y) >= 4.0 {
            if self.can_link && self.linking() {
                let from = &self.nodes[d.index?].path;
                let to = &self.nodes[self.hover?].path;
                if !from.starts_with('?') && !to.starts_with('?') && from != to {
                    self.linking = Linking::Destination(from.clone());
                    return self.choose(self.hover?);
                }
            }
            return None;
        }
        self.choose(d.index?)
    }
    pub fn wheel(&mut self, x: f32, y: f32, delta: f32) {
        if !self.view.area.contains(x, y) {
            return;
        }
        self.view
            .scale(x, y, (delta as f64 * 0.0016).clamp(-0.4, 0.4).exp());
        self.remember_view(None);
        self.hover = self.hit(x, y);
    }
    pub fn insert(&mut self, text: &str) {
        if !self.filter.focused {
            return;
        }
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return;
        }
        self.filter.replace(&clean);
        self.rebuild(true);
    }
    pub fn key(&mut self, vk: u32, ctrl: bool, shift: bool) -> Option<GraphAction> {
        if vk == 0x1b && self.linking() {
            self.stop_link();
            return None;
        }
        if self.filter.focused {
            match vk {
                0x0d if self.nodes.len() == 1 => return self.choose(0),
                0x0d if !self.nodes.is_empty() => {
                    self.filter.focused = false;
                    self.keyboard = true;
                    self.hover = Some(0);
                }
                0x1b => {
                    self.filter = Filter::default();
                    self.rebuild(true);
                }
                0x09 => {
                    self.filter.focused = false;
                    self.keyboard = true;
                }
                _ => {
                    if self.filter.key(vk, ctrl, shift) {
                        self.rebuild(true);
                    }
                }
            }
            return None;
        }
        if ctrl {
            return None;
        }
        self.keyboard = true;
        let step = if shift { 120.0 } else { 40.0 } / self.view.zoom;
        let (cx, cy) = self.view.center();
        match vk {
            0x25 => self.view.cx -= step,
            0x26 => self.view.cy -= step,
            0x27 => self.view.cx += step,
            0x28 => self.view.cy += step,
            0xbb | 0x6b => self.view.scale(cx, cy, 1.2),
            0xbd | 0x6d => self.view.scale(cx, cy, 1.0 / 1.2),
            0x24 => {
                self.fit();
                return None;
            }
            0x09 => {
                self.filter.focused = true;
                self.filter.anchor = 0;
                self.filter.caret = self.filter.text.len();
                self.hover = None;
                return None;
            }
            0x1b => {
                self.hover = None;
                return None;
            }
            0x0d => return self.choose(self.hover?),
            0xdb | 0xdd if !self.nodes.is_empty() => {
                let count = self.nodes.len();
                let i = if vk == 0xdd {
                    self.hover.map_or(0, |i| (i + 1) % count)
                } else {
                    (self.hover.unwrap_or(0) + count - 1) % count
                };
                self.hover = Some(i);
                let p = &self.layout.points[i];
                let (x, y) = self.view.screen(p);
                if (x - cx).abs() > self.view.area.w * 0.5 - 30.0
                    || (y - cy).abs() > self.view.area.h * 0.5 - 30.0
                {
                    self.view.cx = p.x;
                    self.view.cy = p.y;
                }
            }
            _ => return None,
        }
        self.view.fitting = false;
        self.remember_view(None);
        None
    }

    fn draw_tools(&mut self, c: &Canvas, t: Theme, focused: bool) {
        let g = self.tools.global;
        if g.w == 0. {
            return;
        }
        c.round(Rect::new(g.x - 2.0, g.y - 2.0, 102.0, 32.0), 6.0, t.input);
        for (tool, r, s) in [
            (Tool::Global, g, "Global"),
            (Tool::Local, self.tools.local, "Local"),
        ] {
            let active = (tool == Tool::Local) == self.local || self.hot == Some(tool);
            let r = c.button(r, self.hot == Some(tool));
            if active {
                c.round(r, 4.0, t.hover);
            }
            c.centered(r, s, 12.0, 400, if active { t.strong } else { t.dim });
            if tool == Tool::Local && self.active.is_empty() {
                c.overlay(r, t.input, 0.58);
            }
        }
        for (tool, bounds, symbol, caption, enabled, active) in [
            (
                Tool::New,
                self.tools.new,
                Icon::Plus,
                "New note",
                self.can_create,
                false,
            ),
            (
                Tool::Link,
                self.tools.link,
                if self.linking() { Icon::X } else { Icon::Link2 },
                if self.linking() {
                    "Linking"
                } else {
                    "Link notes"
                },
                self.can_link,
                self.linking(),
            ),
            (
                Tool::Labels,
                self.tools.labels,
                Icon::FileText,
                "",
                true,
                self.labels != Labels::Auto,
            ),
        ] {
            let hot = self.hot == Some(tool) && enabled;
            let r = c.button(bounds, hot);
            if active || hot || tool != Tool::Labels {
                c.round(
                    r,
                    5.,
                    if active {
                        t.selected
                    } else if hot {
                        t.hover
                    } else {
                        t.input
                    },
                );
            }
            if tool != Tool::Labels || active {
                c.border(r, 5., if active { t.accent } else { t.line }, 1.);
            }
            let color = if !enabled {
                t.dim
            } else if hot {
                t.strong
            } else if active || tool == Tool::New {
                t.accent
            } else {
                t.ink
            };
            let label = if bounds.w <= 28. { "" } else { caption };
            let with_icon = bounds.w >= 95. || label.is_empty();
            if with_icon {
                let span = if label.is_empty() {
                    14.
                } else {
                    19. + c.measure(label, 12., 500)
                };
                icons::paint(
                    c,
                    symbol,
                    Rect::new(r.x + (r.w - span) * 0.5, r.y + (r.h - 14.) * 0.5, 14., 14.),
                    color,
                );
            }
            if !label.is_empty() {
                let pad = if with_icon { 19. } else { 0. };
                c.centered(
                    Rect::new(r.x + pad, r.y, r.w - pad, r.h),
                    label,
                    12.,
                    500,
                    color,
                );
            }
        }
        let fit = c.button(self.tools.fit, self.hot == Some(Tool::Fit));
        if self.hot == Some(Tool::Fit) {
            c.round(fit, 4.0, t.hover);
        }
        let color = if self.hot == Some(Tool::Fit) {
            t.strong
        } else {
            t.dim
        };
        let (x, y) = (fit.x + fit.w * 0.5, fit.y + fit.h * 0.5);
        for (dx, dy) in [(-1.0, -1.0), (-1., 1.), (1., -1.), (1., 1.)] {
            c.line(
                x + dx * 5.6,
                y + dy * 5.6,
                x + dx * 2.4,
                y + dy * 5.6,
                color,
                1.2,
            );
            c.line(
                x + dx * 5.6,
                y + dy * 5.6,
                x + dx * 5.6,
                y + dy * 2.4,
                color,
                1.2,
            );
        }
        c.circle(x, y, 2.2, color);
        c.circle(
            x,
            y,
            1.0,
            if self.hot == Some(Tool::Fit) {
                t.hover
            } else {
                t.bg
            },
        );

        let field = self.tools.filter;
        let filter = &mut self.filter;
        let editing = focused && filter.focused;
        c.border(field, 5.0, if editing { t.accent } else { t.line }, 1.0);
        let (x, y) = (field.x + 14.8, field.y + 12.8);
        c.circle(x, y, 5.25, t.dim);
        c.circle(x, y, 4.05, t.bg);
        c.line(x + 3.6, y + 3.6, x + 7.2, y + 7.2, t.dim, 1.2);
        let clear = !filter.text.is_empty();
        if clear {
            let (x, y) = (field.x + field.w - 10.0, field.y + 14.0);
            let color = if self.hot == Some(Tool::Clear) {
                t.strong
            } else {
                t.dim
            };
            c.line(x - 3.0, y - 3.0, x + 3.0, y + 3.0, color, 1.1);
            c.line(x + 3.0, y - 3.0, x - 3.0, y + 3.0, color, 1.1);
        }
        let left = field.x + 28.0;
        let width = (field.w - if clear { 47.0 } else { 33.0 }).max(1.0);
        if filter.stops.is_empty() {
            // DirectWrite reports cluster ends. Include the start so the
            // pointer can position the caret before the first character.
            filter.stops.push((0, 0.0));
            filter
                .stops
                .extend(c.advances(&filter.text, 12.0, 400, false, false));
        }
        let advance = |i| {
            filter
                .stops
                .iter()
                .take_while(|(p, _)| *p <= i)
                .last()
                .map_or(0.0, |&(_, x)| x)
        };
        let caret = advance(filter.caret);
        let anchor = advance(filter.anchor);
        filter.origin = left - (caret - width + 1.5).max(0.0);
        c.clip(Rect::new(left, field.y, width, field.h));
        if editing && caret != anchor {
            c.fill(
                Rect::new(
                    filter.origin + anchor.min(caret),
                    field.y + 6.0,
                    (anchor - caret).abs(),
                    16.0,
                ),
                t.selected,
            );
        }
        let (s, color) = if clear {
            (filter.text.as_str(), t.ink)
        } else {
            (
                if width >= 86. {
                    "Filter notes…"
                } else if width >= 32. {
                    "Filter"
                } else {
                    ""
                },
                t.dim,
            )
        };
        c.text(filter.origin, field.y + 6.5, s, 12.0, 400, color);
        if editing {
            let x = filter.origin + caret + 0.5;
            c.line(x, field.y + 6.0, x, field.y + 22.0, t.strong, 1.0);
        }
        c.pop();
    }

    pub fn draw(&mut self, c: &Canvas, r: Rect, t: Theme, focused: bool) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        c.clip(r);
        c.fill(r, t.bg);
        let area = self.arrange(r);
        if area.y > r.y {
            c.fill(Rect::new(r.x, area.y - 1., r.w, 1.), t.line);
        }
        self.view.area = area;
        if area.h > 0.0 {
            self.view.fit(&self.layout.points);
            c.clip(area);
            if self.nodes.is_empty() {
                let text = if !self.filter.text.is_empty() {
                    "No matching notes"
                } else if !self.can_create {
                    "No notes"
                } else if area.w < 245. {
                    "Double-click to create"
                } else {
                    "Right-click to name a new note here"
                };
                let (x, y) = self.view.center();
                c.text(
                    x - c.measure(text, 13.0, 400) * 0.5,
                    y - 12.0,
                    text,
                    13.0,
                    400,
                    colors(t.id).empty,
                );
            } else {
                self.draw_graph(c, t);
            }
            if focused && self.keyboard && !self.filter.focused {
                c.border(area, 0.0, t.fill, 1.0);
            }
            c.pop();
        }
        self.draw_tools(c, t, focused);
        c.pop();
    }

    pub fn draw_status(&self, c: &Canvas, t: Theme, r: Rect) {
        let label;
        let status = if self.linking()
            && self
                .hover
                .is_some_and(|i| self.nodes[i].path.starts_with('?'))
        {
            "Choose an existing note"
        } else if let Linking::Destination(from) = &self.linking {
            label = format!("Choose destination · From {} · Esc to stop", name(from));
            &label
        } else if self.linking() {
            if r.w >= 365. {
                "Linking on · Click two notes or drag between them · Esc to stop"
            } else {
                "Linking on · Esc to stop"
            }
        } else if let Some(i) = self.hover {
            let p = &self.nodes[i].path;
            if p.starts_with('?') {
                label = format!("Unresolved · {}", name(p));
                &label
            } else {
                name(p)
            }
        } else if self.can_create && !self.nodes.is_empty() {
            label = format!(
                "{}    ·    Right-click empty space to add a note",
                self.summary
            );
            if c.measure(&label, 12., 400) <= r.w {
                &label
            } else {
                &self.summary
            }
        } else {
            &self.summary
        };
        c.clip(r);
        c.text(
            r.x,
            r.y + 5.,
            status,
            12.,
            400,
            if self.linking() { t.accent } else { t.dim },
        );
        c.pop();
    }

    fn draw_graph(&mut self, c: &Canvas, t: Theme) {
        let palette = colors(t.id);
        let area = self.view.area;
        let focus = self.hover.or(self.focus);
        let z = self.view.zoom as f32;
        let scale = z.powf(0.65);
        let positions: Vec<_> = self
            .layout
            .points
            .iter()
            .map(|p| self.view.screen(p))
            .collect();
        let faded = self.hover.is_some();
        let source = match &self.linking {
            Linking::Destination(path) => self.nodes.iter().position(|n| &n.path == path),
            Linking::Source => self
                .drag
                .as_ref()
                .and_then(|d| d.index)
                .filter(|&i| !self.nodes[i].path.starts_with('?')),
            Linking::Off => None,
        };
        let outside = |x: f32, y: f32| {
            x < area.x - 18.0
                || x > area.x + area.w + 18.0
                || y < area.y - 18.0
                || y > area.y + area.h + 18.0
        };
        for bright in [false, true] {
            if bright && focus.is_none() {
                continue;
            }
            let color = match (bright, faded) {
                (true, true) => palette.hover,
                (true, false) => palette.active,
                (false, true) => palette.dim_edge,
                (false, false) => palette.edge,
            };
            let width = if bright { 1.2 } else { 0.85 };
            for &(i, j) in &self.pairs {
                if (Some(i) == focus || Some(j) == focus) != bright {
                    continue;
                }
                let (x, y) = positions[i];
                if i == j {
                    let rr = self.nodes[i].radius(scale) + 2.0;
                    c.border(
                        Rect::new(x - rr, y - 2.0 * rr, rr * 2.0, rr * 2.0),
                        rr,
                        color,
                        width,
                    );
                } else {
                    let (u, v) = positions[j];
                    if x.max(u) < area.x
                        || x.min(u) > area.x + area.w
                        || y.max(v) < area.y
                        || y.min(v) > area.y + area.h
                    {
                        continue;
                    }
                    c.line(x, y, u, v, color, width);
                }
            }
        }
        if let Some(i) = source {
            let (x, y) = positions[i];
            if let Some((u, v)) = self.pointer.filter(|&(u, v)| area.contains(u, v)) {
                let (u, v) = self.hover.map_or((u, v), |j| positions[j]);
                c.line(x, y, u, v, t.accent, 1.5);
            }
            let radius = self.nodes[i].radius(scale) + 4.;
            c.border(
                Rect::new(x - radius, y - radius, 2. * radius, 2. * radius),
                radius,
                t.accent,
                1.5,
            );
        }
        let mut labels = Vec::new();
        for (i, node) in self.nodes.iter().enumerate() {
            let (x, y) = positions[i];
            if outside(x, y) {
                continue;
            }
            let rr = node.radius(scale);
            let prominent = focus == Some(i)
                || source == Some(i)
                || self
                    .hover
                    .is_some_and(|h| self.nodes[h].neighbors.binary_search(&i).is_ok());
            let visible = match self.labels {
                Labels::Auto => !faded && (z >= 0.42 || node.neighbors.len() as f32 * z > 1.5),
                Labels::More => true,
                Labels::Focus => false,
            };
            if prominent || visible {
                labels.push(i);
            }
            if focus == Some(i) {
                continue;
            }
            if source == Some(i) {
                c.circle(x, y, rr, t.accent);
            } else if faded && !prominent {
                c.circle(x, y, rr, palette.dim_node);
            } else if node.path.starts_with('?') {
                c.circle(x, y, rr + 0.5, palette.outline);
                c.circle(x, y, rr - 0.5, t.bg);
            } else {
                c.circle(x, y, rr, palette.node);
            }
        }
        if let Some(i) = focus {
            let (x, y) = positions[i];
            let rr = self.nodes[i].radius(scale);
            c.circle(x, y, rr + 0.5, palette.rim);
            c.circle(x, y, rr - 0.5, palette.focus);
        }
        labels.sort_by_key(|&i| {
            (
                focus != Some(i),
                std::cmp::Reverse(self.nodes[i].neighbors.len()),
            )
        });
        let mut occupied = LabelGrid::new(area);
        let slot = if z < 0.65 {
            0
        } else if z > 1.3 {
            2
        } else {
            1
        };
        let size = [11.0, 13.0, 14.0][slot];
        for i in labels {
            let node = &mut self.nodes[i];
            let (px, py) = positions[i];
            let y = py + node.radius(scale) + 17.0;
            if node.label_width[slot] == 0.0 {
                node.label_width[slot] = c.measure(&node.label, size, 400);
            }
            let half = node.label_width[slot] * 0.5 + 4.0;
            let x = (area.x + half).max((area.x + area.w - half).min(px));
            if !occupied.claim(x, y, half) {
                continue;
            }
            let color = if focus == Some(i) {
                palette.label_focus
            } else if node.path.starts_with('?') {
                palette.label_open
            } else {
                palette.label
            };
            let left = x - half + 4.0;
            let top = y - size * 0.98;
            // A narrow halo keeps labels legible where links cross the text.
            for (dx, dy) in [(-1., 0.), (1., 0.), (0., -1.), (0., 1.)] {
                c.text(left + dx, top + dy, &node.label, size, 400, t.bg);
            }
            c.text(left, top, &node.label, size, 400, color);
        }
    }
}

// Reserve two rows per label. Coordinates are relative to the pane so dragging
// the split does not accidentally shift a label into an occupied grid cell.
struct LabelGrid {
    area: Rect,
    cells: Vec<bool>,
    stride: usize,
}
impl LabelGrid {
    fn new(area: Rect) -> Self {
        let stride = (area.w / 16.0).ceil() as usize + 2;
        let rows = (area.h / 16.0).ceil() as usize + 3;
        Self {
            area,
            stride,
            cells: vec![false; stride * rows],
        }
    }
    fn claim(&mut self, x: f32, y: f32, half: f32) -> bool {
        let start = ((x - half - self.area.x) / 16.).floor() as usize;
        let end = (((x + half - self.area.x) / 16.).ceil() as usize).min(self.stride - 1);
        let row = ((y - 13.0 - self.area.y) / 16.).floor() as usize * self.stride;
        if start > end || row + self.stride + end >= self.cells.len() {
            return false;
        }
        if (start..=end).any(|k| self.cells[row + k] || self.cells[row + k + self.stride]) {
            return false;
        }
        for k in start..=end {
            self.cells[row + k] = true;
            self.cells[row + k + self.stride] = true;
        }
        true
    }
}

struct Palette {
    empty: u32,
    hover: u32,
    active: u32,
    dim_edge: u32,
    edge: u32,
    dim_node: u32,
    node: u32,
    focus: u32,
    outline: u32,
    rim: u32,
    label_focus: u32,
    label_open: u32,
    label: u32,
}

fn colors(id: u8) -> Palette {
    match id {
        1 => Palette {
            empty: 0x99999f,
            hover: 0x8563d5,
            active: 0x605286,
            dim_edge: 0x2c2c2e,
            edge: 0x424246,
            dim_node: 0x454548,
            node: 0xaaaab1,
            focus: 0x9e80f9,
            outline: 0x82828d,
            rim: 0xc0acff,
            label_focus: 0xe2d8ff,
            label_open: 0x9f9fa5,
            label: 0xceced2,
        },
        2 => Palette {
            empty: 0x606774,
            hover: 0x7552bc,
            active: 0xa793dc,
            dim_edge: 0xeeeeef,
            edge: 0xced2d8,
            dim_node: 0xd2d4da,
            node: 0x657183,
            focus: 0x7153ba,
            outline: 0x778291,
            rim: 0x5c419a,
            label_focus: 0x4c3288,
            label_open: 0x5c6570,
            label: 0x303848,
        },
        _ => Palette {
            empty: 0x93a4ad,
            hover: 0x60a5fa,
            active: 0x335e92,
            dim_edge: 0x18181b,
            edge: 0x353539,
            dim_node: 0x353538,
            node: 0xa5b5bc,
            focus: 0x60a5fa,
            outline: 0x85959f,
            rim: 0xbedbff,
            label_focus: 0xd4e7ff,
            label_open: 0x9baab5,
            label: 0xd0d8df,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Graph {
        let mut g = Graph::default();
        g.view.area = g.tools.arrange(Rect::new(270.0, 79.0, 1090.0, 716.0));
        let paths = ["A.md", "Map/B.md", "Lake/B.md", "D.md"].map(String::from);
        let mut index = crate::links::Index::default();
        for (p, text) in paths
            .iter()
            .zip(["[[Map/B]] [[Unwritten]]", "[[A]]", "", "[[D]]"])
        {
            index.set(p, text);
        }
        g.update(Some(Topology::read(&paths, &index, false)), "A.md");
        g
    }

    fn click(g: &mut Graph, (x, y): (f32, f32)) -> Option<GraphAction> {
        g.press(x, y, false);
        g.up(x, y)
    }

    #[test]
    fn toolbar_stays_visible_and_disjoint_when_resized() {
        let mut tools = Toolbar::default();
        for width in (48..=1440).rev() {
            let pane = Rect::new(270., 79., width as f32, 602.);
            let area = tools.arrange(pane);
            let rects = [
                tools.new,
                tools.link,
                tools.labels,
                tools.global,
                tools.local,
                tools.fit,
                tools.filter,
            ];
            for (i, a) in rects.iter().enumerate() {
                if width < 118 {
                    assert_eq!(*a, Rect::default());
                    continue;
                }
                assert!(
                    a.x >= pane.x + 2.
                        && a.x + a.w <= pane.x + pane.w - 2.
                        && a.y >= pane.y + 2.
                        && a.y + a.h <= area.y - 2.,
                    "width {width}: {a:?}"
                );
                for b in &rects[i + 1..] {
                    assert!(
                        a.x + a.w <= b.x
                            || a.y + a.h <= b.y
                            || b.x + b.w <= a.x
                            || b.y + b.h <= a.y,
                        "width {width}: {a:?} overlaps {b:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn click_and_drag_emit_exact_paths_without_moving_nodes() {
        let mut g = fixture();
        g.permissions(true, true);
        let link = (g.tools.link.x + 8., g.tools.link.y + 9.);
        let source = g.view.screen(&g.layout.points[1]);
        let target = g.view.screen(&g.layout.points[2]);
        let missing = g.view.screen(&g.layout.points[4]);
        let expected = || Some(GraphAction::Link("Map/B.md".into(), "Lake/B.md".into()));
        assert_eq!(click(&mut g, link), None);
        assert_eq!(click(&mut g, missing), None);
        assert_eq!(click(&mut g, source), None);
        assert_eq!(click(&mut g, missing), None);
        assert_eq!(click(&mut g, target), expected());
        assert!(matches!(g.linking, Linking::Source));
        g.press(source.0, source.1, false);
        assert!(g.mouse_move(target.0, target.1));
        assert_eq!(g.up(target.0, target.1), expected());
        assert!(!g.layout.points[1].pinned);
        assert!(g.linking());
        click(&mut g, link);
        assert!(!g.linking());
        g.start_link("");
        click(&mut g, source);
        g.key(27, false, false);
        assert_eq!(
            click(&mut g, target),
            Some(GraphAction::Open("Lake/B.md".into()))
        );
    }

    #[test]
    fn filtered_keyboard_linking_and_topology_removal() {
        let mut g = fixture();
        g.permissions(true, true);
        let link = (g.tools.link.x + 8., g.tools.link.y + 9.);
        click(&mut g, link);
        g.key(9, false, false);
        g.insert("Map/");
        assert_eq!(g.nodes.len(), 1);
        assert_eq!(g.key(13, false, false), None);
        assert_eq!(g.nodes.len(), 5);
        g.key(9, false, false);
        g.insert("Lake/");
        assert_eq!(
            g.key(13, false, false),
            Some(GraphAction::Link("Map/B.md".into(), "Lake/B.md".into()))
        );
        assert_eq!(g.nodes.len(), 5);
        assert!(matches!(g.linking, Linking::Source));
        g.key(9, false, false);
        g.insert("D");
        assert_eq!(g.key(13, false, false), None);
        g.key(9, false, false);
        g.insert("Map/");
        assert_eq!(
            g.key(13, false, false),
            Some(GraphAction::Link("D.md".into(), "Map/B.md".into()))
        );
        g.start_link("D.md");
        let mut data = fixture().topology;
        data.paths[3] = "E.md".into();
        g.update(Some(data), "A.md");
        assert!(matches!(g.linking, Linking::Source));
        g.update(Some(Topology::default()), "");
        assert!(!g.linking());
    }

    #[test]
    fn reserved_header_is_outside_canvas_and_toolbar() {
        let mut g = fixture();
        g.header(112., 48.);
        g.view.area = g.arrange(Rect::new(270., 40., 1090., 755.));
        assert_eq!(g.view.area, Rect::new(270., 80., 1090., 715.));
        assert_eq!(g.tools.global.x, 392.);
        assert_eq!(g.tools.global.y, 46.);
        assert_eq!(g.tools.fit.x + g.tools.fit.w, 1302.);
        for x in [284., 422., 1350.] {
            assert_eq!(g.context(x, 60.), None);
            g.press(x, 60., true);
            assert!(g.drag.is_none());
        }
        assert_eq!(g.context(280., 100.), Some(String::new()));
        g.header(0., 48.);
        g.view.area = g.arrange(Rect::new(270., 40., 150., 755.));
        assert_eq!(g.context(400., 60.), None);
        assert_eq!(g.view.area.w, 150.);
    }

    #[test]
    fn contextual_source_tracks_its_path_across_updates_and_checks_permissions() {
        let mut g = fixture();
        let (x, y) = g.view.screen(&g.layout.points[4]);
        assert_eq!(g.context(x, y).as_deref(), Some("?Unwritten"));
        g.start_link("D.md");
        assert!(!g.linking());
        g.permissions(true, true);
        g.start_link("?Unwritten");
        g.start_link("Deleted.md");
        assert!(!g.linking());
        g.start_link("D.md");
        let mut data = fixture().topology;
        data.paths.insert(3, "Other.md".into());
        data.edges.clear();
        g.update(Some(data), "A.md");
        assert_eq!(
            g.choose(3),
            Some(GraphAction::Link("D.md".into(), "Other.md".into()))
        );
        assert!(g.linking());
        g.permissions(true, false);
        assert!(!g.linking());
    }

    #[test]
    fn placing_a_note_at_the_click_respects_zoom_and_existing_pins() {
        let mut g = fixture();
        g.permissions(true, true);
        g.layout.points[0].pinned = true;
        let local = g.tools.local;
        click(&mut g, (local.x + 6., local.y + 6.));
        g.key(9, false, false);
        g.insert("A");
        let (x, y) = (g.view.area.x + 45., g.view.area.y + 125.);
        g.wheel(x, y, 120.);
        let first = g.view.screen(&g.layout.points[0]);
        assert_eq!(g.context(x, y), Some(String::new()));
        let mut data = fixture().topology;
        data.paths.push("New.md".into());
        g.update(Some(data), "A.md");
        g.place("New.md", x, y);
        assert!(!g.local);
        assert!(g.filter.text.is_empty());
        for _ in 0..90 {
            g.tick();
        }
        assert_eq!(g.view.screen(&g.layout.points[0]), first);
        assert_eq!(g.context(x, y).as_deref(), Some("New.md"));
        let i = g.hit(x, y).unwrap();
        assert!(g.layout.points[i].pinned);
        assert_eq!(g.view.screen(&g.layout.points[i]), (x, y));
        assert!(!g.moving());
    }

    #[test]
    fn creation_requires_permission_and_deliberate_release() {
        let mut g = fixture();
        let new = (g.tools.new.x + 8., g.tools.new.y + 7.);
        let link = (g.tools.link.x + 8., g.tools.link.y + 7.);
        let (x, y) = (g.view.area.x + 6., g.view.area.y + 10.);
        assert_eq!(click(&mut g, new), None);
        click(&mut g, link);
        assert!(!g.linking());
        g.press(x, y, true);
        assert_eq!(g.up(x, y), None);
        g.permissions(true, true);
        assert_eq!(click(&mut g, new), Some(GraphAction::New));
        g.press(new.0, new.1, false);
        assert_eq!(g.up(x, y), None);
        assert_eq!(click(&mut g, (x, y)), None);
        g.press(x, y, true);
        assert_eq!(g.up(x, y), Some(GraphAction::New));
        g.press(x, y, true);
        g.mouse_move(x + 16., y);
        assert_eq!(g.up(x + 16., y), None);
    }

    #[test]
    fn global_local_duplicate_labels_and_missing_paths() {
        let mut graph = fixture();
        assert_eq!(graph.counts(), (5, 3));
        assert_eq!(graph.nodes[1].label, "Map/B");
        assert_eq!(graph.nodes[2].label, "Lake/B");
        let button = graph.tools.local;
        graph.press(button.x + 1., button.y + 1., false);
        assert_eq!(graph.counts(), (3, 2));
        assert_eq!(graph.nodes[1].label, "B");
        assert_eq!(graph.nodes[2].path, "?Unwritten");
        graph.update(None, "D.md");
        assert_eq!(graph.counts(), (1, 1));
        assert!(!graph.moving());
        graph.update(None, "");
        assert_eq!(graph.counts(), (5, 3));
        assert!(!graph.local);
    }

    #[test]
    fn editing_filter_and_keyboard_traversal_return_actual_paths() {
        let mut graph = fixture();
        let r = graph.tools.filter;
        graph.press(r.x + 10., r.y + 5., false);
        graph.up(r.x + 10., r.y + 5.);
        graph.insert("map/🌿");
        assert_eq!(graph.counts(), (0, 0));
        graph.key(8, false, false);
        assert_eq!(graph.counts(), (1, 0));
        assert_eq!(
            graph.key(13, false, false),
            Some(GraphAction::Open("Map/B.md".into()))
        );
        graph.key(65, true, false);
        assert_eq!(graph.selected_text(), "map/");
        graph.insert("unwritten");
        assert_eq!(
            graph.key(13, false, false),
            Some(GraphAction::Open("?Unwritten".into()))
        );
        graph.key(27, false, false);
        assert!(!graph.filtering());
        assert_eq!(graph.counts(), (5, 3));
        graph.key(0xdb, false, false);
        assert_eq!(
            graph.key(13, false, false),
            Some(GraphAction::Open("?Unwritten".into()))
        );
        graph.key(0xdd, false, false);
        assert_eq!(
            graph.key(13, false, false),
            Some(GraphAction::Open("A.md".into()))
        );
    }

    #[test]
    fn hover_click_pan_zoom_drag_pin_and_fit() {
        let mut g = fixture();
        for _ in 0..72 {
            g.tick();
        }
        let (x, y) = g.view.screen(&g.layout.points[0]);
        assert!(g.mouse_move(x, y));
        assert_eq!(g.hover, Some(0));
        assert!(!g.mouse_move(x, y));
        g.press(x, y, false);
        assert_eq!(g.up(x + 1., y), Some(GraphAction::Open("A.md".into())));
        let corner = (g.view.area.x + 12., g.view.area.y + 14.);
        g.press(corner.0, corner.1, false);
        g.mouse_move(corner.0 + 40., corner.1);
        assert!(g.up(corner.0 + 40., corner.1).is_none());
        let (after, _) = g.view.screen(&g.layout.points[0]);
        assert!((after - x - 40.).abs() < 0.001);
        let before = g.view.world(x, y);
        g.wheel(x, y, 120.);
        let anchored = g.view.world(x, y);
        assert!((before.0 - anchored.0).abs() < 1e-6 && (before.1 - anchored.1).abs() < 1e-6);
        g.key(0x24, false, false);
        g.press(x, y, false);
        g.mouse_move(x + 45., y - 50.);
        assert!(g.up(x + 45., y - 50.).is_none());
        let p = g.layout.points[0];
        assert!(p.pinned);
        assert_eq!(g.hit(x + 45., y - 50.), Some(0));
        g.filter.focused = true;
        g.insert("Lake");
        g.key(27, false, false);
        for _ in 0..72 {
            g.tick();
        }
        assert_eq!(g.layout.points[0].x, p.x);
        assert_eq!(g.layout.points[0].y, p.y);
    }

    #[test]
    fn unchanged_links_do_not_restart_settled_layout() {
        let mut g = fixture();
        for _ in 0..72 {
            g.tick();
        }
        assert!(!g.moving());
        assert!(g.layout.tree.cells.is_empty());
        assert_eq!(g.layout.springs.capacity(), 0);
        let data = fixture().topology;
        let x = g.layout.points[0].x;
        g.update(Some(data), "Map/B.md");
        g.tick();
        assert!(!g.moving());
        assert_eq!(g.layout.points[0].x, x);
        let mut data = fixture().topology;
        data.paths.pop();
        data.edges = vec![(0, 1), (1, 0)];
        g.update(Some(data), "Map/B.md");
        assert!(!g.layout.springs.is_empty());
        assert_eq!(g.counts(), (4, 1));
        assert!(!g.hidden.contains_key("?Unwritten"));
        assert!(g.moving());
    }

    #[test]
    fn legacy_example_matches_first_frame_and_final_layout() {
        // Reference coordinates from the existing example's 28 visible links
        // in graph-worker.ts, measured with d3-force 3.0.1.
        let mut layout = Layout::default();
        layout.points = (0..13).map(Point::seed).collect();
        layout.restart(
            &[
                (0, 10),
                (0, 9),
                (0, 5),
                (0, 2),
                (0, 1),
                (0, 11),
                (0, 12),
                (1, 2),
                (1, 4),
                (1, 3),
                (2, 10),
                (2, 9),
                (2, 8),
                (3, 7),
                (3, 6),
                (3, 0),
                (4, 5),
                (4, 9),
                (5, 8),
                (6, 9),
                (7, 10),
                (7, 0),
                (8, 9),
                (8, 11),
                (9, 10),
                (9, 5),
                (10, 1),
                (11, 10),
            ],
            true,
        );
        layout.step();
        assert!((layout.points[0].x - 4.3069).abs() < 0.001);
        assert!((layout.points[0].y + 3.9655).abs() < 0.001);
        for _ in 1..72 {
            layout.step();
        }
        assert_eq!(layout.alpha, 0.0);
        let expected = [
            (58.6931, 46.228),
            (-54.766, 38.8503),
            (-9.6677, -88.1854),
            (22.8703, 138.7578),
            (-88.0812, -115.848),
            (66.73, -114.8314),
            (-88.2651, 157.5478),
            (27.1476, -56.5311),
            (126.1474, -4.4405),
            (-24.924, -2.5897),
            (106.0816, -40.7593),
            (177.5195, 90.7811),
            (-121.7554, 4.9883),
        ];
        for (p, (x, y)) in layout.points.iter().zip(expected) {
            assert!((p.x - x).hypot(p.y - y) < 0.01, "{p:?} expected {x} {y}");
        }
    }

    #[test]
    fn coincident_points_settle_without_unbounded_subdivision() {
        let mut layout = Layout::default();
        layout.points = vec![Point::default(); 32];
        layout.points[0].pinned = true;
        layout.restart(&[(1, 2), (0, 1)], true);
        for _ in 0..72 {
            layout.step();
        }
        assert_eq!(layout.points[0].x, 0.);
        assert!(layout
            .points
            .iter()
            .all(|p| p.x.is_finite() && p.y.is_finite()));
        assert_ne!(layout.points[1].x, layout.points[2].x);
    }

    #[test]
    fn labels_reserve_cells_inside_offset_panels() {
        let mut grid = LabelGrid::new(Rect::new(710., 149., 260., 420.));
        assert!(grid.claim(780., 250., 50.));
        assert!(!grid.claim(820., 255., 24.));
        assert!(grid.claim(820., 300., 24.));
        assert!(grid.claim(970., 566., 98.));
    }
}

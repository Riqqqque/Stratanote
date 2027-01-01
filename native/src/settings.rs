//! The workspace owns settings state. Hit-test this list from the end so that
//! the open theme menu consumes a click before the rows underneath it.
use crate::{
    draw::{Canvas, Rect, Theme},
    icons::{paint, Icon},
};

const OPTIONS: [(&str, &str); 3] = [
    ("midnight", "Midnight · dark"),
    ("charcoal", "Charcoal · dark"),
    ("paper", "Paper · light"),
];
const SMALL: f32 = 14.0 / 1.2;
const LEADING: f32 = SMALL * 1.5;

fn status_lines(c: &Canvas, message: &str, width: f32, limit: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for mut text in message.lines() {
        while !text.is_empty() {
            if lines.len() == limit {
                return lines;
            }
            if c.measure(text, SMALL, 400) <= width {
                lines.push(text.to_owned());
                break;
            }
            // A diagnostic can contain an unbroken filename or URL.
            let last = lines.len() + 1 == limit;
            let room = if last {
                width - c.measure("…", SMALL, 400)
            } else {
                width
            };
            let end = c
                .advances(text, SMALL, 400, false, false)
                .into_iter()
                .take_while(|&(_, x)| x <= room)
                .last()
                .map_or_else(|| text.chars().next().unwrap().len_utf8(), |(end, _)| end);
            let prefix = &text[..end];
            if last {
                lines.push(format!("{prefix}…"));
                return lines;
            }
            let split = prefix
                .rfind(char::is_whitespace)
                .filter(|&i| i > 0)
                .unwrap_or(end);
            lines.push(text[..split].trim_end().to_owned());
            text = text[split..].trim_start();
        }
    }
    lines
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    c: &Canvas,
    t: Theme,
    w: f32,
    h: f32,
    mx: f32,
    my: f32,
    expanded: bool,
    auto: bool,
    configured: bool,
    update: &str,
    ready: bool,
    local: bool,
    animations: bool,
) -> Vec<(Rect, &'static str)> {
    let width = 470.0_f32.min(w * 0.9);
    let inner = width - 50.0;
    let message = if !configured && update.is_empty() {
        "No signed release channel is configured for this local build."
    } else {
        update
    };
    let max_lines = 1 + ((h - 386.0) / LEADING).clamp(0.0, 7.0) as usize;
    let lines = status_lines(c, message, inner, max_lines);
    let extra = lines.len().saturating_sub(1) as f32 * LEADING;
    let height = 362.0 + extra;
    let x = (w - width) * 0.5;
    let y = (h - height) * 0.5;
    let left = x + 25.0;
    let right = x + width - 25.0;
    let dialog = Rect::new(x, y, width, height);
    let mut hits = vec![
        (Rect::new(0.0, 0.0, w, y), "close"),
        (Rect::new(0.0, y + height, w, y), "close"),
        (Rect::new(0.0, y, x, height), "close"),
        (Rect::new(x + width, y, x, height), "close"),
    ];
    c.overlay(Rect::new(0.0, 0.0, w, h), 0, 7.0 / 15.0);
    c.round(dialog, 12.0, t.panel);
    c.border(dialog, 12.0, t.line, 1.0);
    c.text(left, y + 18.0, "Settings", 18.0, 600, t.strong);

    let hover = |r: Rect| !expanded && r.contains(mx, my);
    let close = Rect::new(right - 32., y + 13., 32., 32.);
    let visual = c.button(close, hover(close));
    if hover(close) {
        c.round(visual, 6.0, t.hover);
    }
    paint(
        c,
        Icon::X,
        visual.inset((visual.w - 17.) * 0.5, (visual.h - 17.) * 0.5),
        if hover(close) { t.strong } else { t.dim },
    );
    hits.push((close, "close"));

    c.text(left, y + 55.5, "Color theme", 14.0, 400, t.ink);
    let select = Rect::new(right - 168.0, y + 48.0, 168.0, 32.0);
    let visual = c.button(select, hover(select));
    c.round(visual, 5.0, t.input);
    let outline = if expanded {
        t.accent
    } else if hover(select) {
        t.dim
    } else {
        t.line
    };
    c.border(visual, 5.0, outline, 1.0);
    let active = usize::from(t.id).min(OPTIONS.len() - 1);
    c.left(
        Rect::new(visual.x + 12., visual.y, visual.w - 36., visual.h),
        OPTIONS[active].1,
        13.333,
        400,
        t.ink,
    );
    paint(
        c,
        Icon::ChevronDown,
        Rect::new(
            visual.x + visual.w - 20.0,
            visual.y + (visual.h - 14.) * 0.5,
            14.0,
            14.0,
        ),
        t.ink,
    );
    hits.push((select, "theme"));

    // Keep the entire label clickable and move it with its switch.
    let toggle = |row: Rect, label: &str, enabled: bool, on: bool| {
        let hot = enabled && hover(row);
        let visual = c.button(row, hot);
        let track = Rect::new(
            visual.x + visual.w - 34.,
            visual.y + (visual.h - 18.) * 0.5,
            34.,
            18.,
        );
        let label_width = c.measure(label, 14., 400).ceil() + 2.;
        c.centered(
            Rect::new(visual.x, visual.y, label_width, visual.h),
            label,
            14.,
            400,
            if !enabled {
                t.dim
            } else if hot {
                t.strong
            } else {
                t.ink
            },
        );
        c.round(track, 9., if on { t.fill } else { t.input });
        if hot || !on {
            c.border(track, 9., if hot { t.accent } else { t.dim }, 1.);
        }
        c.circle(
            track.x + if on { 25. } else { 9. },
            track.y + 9.,
            6.,
            if on {
                0xffffff
            } else if hot {
                t.strong
            } else {
                t.sub
            },
        );
        if !enabled {
            c.overlay(track, t.panel, 0.35);
        }
    };
    let motion = Rect::new(left, y + 86., inner, 30.);
    toggle(motion, "Hover animations", true, animations);
    hits.push((motion, "animations"));
    for offset in [122.0, 209.0] {
        c.fill(Rect::new(left, y + offset, inner, 1.0), t.line);
    }
    let action = |row: Rect, icon: Icon, label: &str, enabled: bool| {
        let hot = enabled && hover(row);
        let visual = c.button(row, hot);
        c.round(visual, 6.0, if hot { t.selected } else { t.input });
        c.border(visual, 6.0, if hot { t.accent } else { t.line }, 1.);
        let color = if hot { t.strong } else { t.ink };
        let label_width = c.measure(label, 14., 400).min(visual.w - 24.);
        let start = visual.x + (visual.w - label_width - 24.) * 0.5;
        paint(
            c,
            icon,
            Rect::new(start, visual.y + (visual.h - 17.) * 0.5, 17.0, 17.0),
            color,
        );
        c.centered(
            Rect::new(start + 24., visual.y, label_width, visual.h),
            label,
            14.,
            400,
            color,
        );
    };
    let sharing = Rect::new(left, y + 131., inner, 32.);
    action(sharing, Icon::Users, "Sharing & MCP agents", true);
    hits.push((sharing, "sharing"));
    let half = (inner - 8.) * 0.5;
    if local {
        let sync = Rect::new(left, y + 168., half, 32.);
        action(sync, Icon::RefreshCw, "Vault sync", true);
        hits.push((sync, "sync"));
    }
    let backup = Rect::new(
        if local { right - half } else { left },
        y + 168.,
        if local { half } else { inner },
        32.,
    );
    action(backup, Icon::FolderOpen, "Backups and export", true);
    hits.push((backup, "backup"));

    c.text(
        left,
        y + 224.0,
        concat!("Stratanote ", env!("CARGO_PKG_VERSION")),
        14.0,
        600,
        t.strong,
    );
    let automatic = Rect::new(left, y + 252., inner, 30.);
    toggle(
        automatic,
        "Automatically update when I quit",
        configured,
        auto,
    );
    if configured {
        hits.push((automatic, "auto"));
    }
    for (i, text) in lines.iter().enumerate() {
        c.text(
            left,
            y + 286.0 + LEADING * i as f32,
            text,
            SMALL,
            400,
            t.dim,
        );
    }
    let check_text = "Check for updates";
    let check = Rect::new(
        left,
        y + 309.0 + extra,
        48.0 + c.measure(check_text, 14.0, 400),
        32.0,
    );
    action(check, Icon::RefreshCw, check_text, configured);
    if configured {
        hits.push((check, "check"));
    } else {
        c.overlay(check, t.panel, 0.35);
    }
    if ready {
        let label = "Install and restart";
        let install = Rect::new(
            left + check.w + 8.0,
            check.y,
            24.0 + c.measure(label, 14.0, 400),
            32.0,
        );
        let visual = c.button(install, hover(install));
        c.round(visual, 6.0, t.fill);
        if hover(install) {
            c.border(visual, 6.0, t.accent, 1.0);
        }
        c.centered(visual, label, 14., 400, 0xffffff);
        hits.push((install, "install"));
    }

    if expanded {
        // Consume the first click outside the popup to collapse it.
        hits.push((Rect::new(0.0, 0.0, w, h), "theme"));
        let menu = Rect::new(select.x, select.y + select.h + 4.0, select.w, 98.0);
        c.round(menu, 7.0, t.panel);
        c.border(menu, 7.0, t.line, 1.0);
        for (i, (key, label)) in OPTIONS.into_iter().enumerate() {
            let item = Rect::new(
                menu.x + 4.0,
                menu.y + 4.0 + i as f32 * 30.0,
                menu.w - 8.0,
                30.0,
            );
            let visual = c.button(item, item.contains(mx, my));
            let color = if i == active {
                c.round(visual, 5.0, t.selected);
                paint(
                    c,
                    Icon::Check,
                    Rect::new(
                        visual.x + 5.0,
                        visual.y + (visual.h - 15.) * 0.5,
                        15.0,
                        15.0,
                    ),
                    t.accent,
                );
                t.accent
            } else if item.contains(mx, my) {
                c.round(visual, 5.0, t.hover);
                t.strong
            } else {
                t.ink
            };
            c.left(visual.inset(22., 0.), label, 13.333, 400, color);
            hits.push((item, key));
        }
    }
    hits
}

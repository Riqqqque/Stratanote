use crate::draw::{Canvas, Rect};
#[repr(usize)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    PanelLeft,
    Command,
    Search,
    Network,
    Columns2,
    Users,
    FolderOpen,
    Settings,
    Files,
    FilePlus2,
    RefreshCw,
    ArrowUpDown,
    ChevronsDownUp,
    ChevronDown,
    ChevronRight,
    Ellipsis,
    Trash2,
    FileText,
    X,
    Plus,
    PanelRight,
    PencilLine,
    CodeXml,
    BookOpen,
    Link2,
    Check,
    ImagePlus,
}
pub fn paint(c: &Canvas, icon: Icon, r: Rect, color: u32) {
    let index = icon as usize;
    let key = ((index as u64 + 1) << 32) | color as u64;
    c.bitmap(r, key, 64, 64, || {
        let mask = &include_bytes!("../icons.bin")[index * 4096..(index + 1) * 4096];
        let mut data = Vec::with_capacity(16384);
        for &a in mask {
            for shift in [0, 8, 16] {
                data.push((((color >> shift) & 255) * a as u32 / 255) as u8)
            }
            data.push(a)
        }
        data
    });
}
pub fn logo(c: &Canvas, r: Rect) {
    c.bitmap(r, 0xf00000000000, 256, 256, || {
        let mut bytes = image::load_from_memory(include_bytes!("../../src-tauri/icons/icon.png"))
            .expect("Embedded icon")
            .into_rgba8()
            .into_raw();
        for p in bytes.chunks_exact_mut(4) {
            p.swap(0, 2);
            let a = p[3];
            for v in &mut p[..3] {
                *v = (*v as u16 * a as u16 / 255) as u8
            }
        }
        bytes
    });
}

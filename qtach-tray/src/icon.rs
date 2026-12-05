//! Tray icon: a neon battery, drawn by hand into ARGB32 (network byte order) for ksni.

const SIZE: usize = 64;
const CYAN: [u8; 3] = [0x00, 0xf0, 0xff];
const AMBER: [u8; 3] = [0xff, 0xb0, 0x00];
const RED: [u8; 3] = [0xff, 0x33, 0x55];
const MAGENTA: [u8; 3] = [0xff, 0x2b, 0xd6];

struct Canvas(Vec<u8>);

impl Canvas {
    fn new() -> Canvas {
        Canvas(vec![0; SIZE * SIZE * 4])
    }
    fn put(&mut self, x: i32, y: i32, rgb: [u8; 3], a: u8) {
        if x < 0 || y < 0 || x >= SIZE as i32 || y >= SIZE as i32 {
            return;
        }
        let i = (y as usize * SIZE + x as usize) * 4;
        if self.0[i] >= a {
            return; // keep the stronger pixel (glow under lines)
        }
        self.0[i..i + 4].copy_from_slice(&[a, rgb[0], rgb[1], rgb[2]]);
    }
    fn rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, rgb: [u8; 3], a: u8) {
        for y in y0..y1 {
            for x in x0..x1 {
                self.put(x, y, rgb, a);
            }
        }
    }
    /// Outline of width `w`, with a soft 2-px glow around it.
    fn frame(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, w: i32, rgb: [u8; 3], a: u8) {
        for g in (1..=2).rev() {
            let ga = (a as u32 * (3 - g) as u32 / 8) as u8;
            self.frame_solid(x0 - g, y0 - g, x1 + g, y1 + g, w + 2 * g, rgb, ga);
        }
        self.frame_solid(x0, y0, x1, y1, w, rgb, a);
    }
    fn frame_solid(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, w: i32, rgb: [u8; 3], a: u8) {
        self.rect(x0, y0, x1, y0 + w, rgb, a);
        self.rect(x0, y1 - w, x1, y1, rgb, a);
        self.rect(x0, y0, x0 + w, y1, rgb, a);
        self.rect(x1 - w, y0, x1, y1, rgb, a);
    }
}

/// 3×5 pixel font: one row per u8, bits 2..0 = left..right.
fn glyph(ch: char) -> [u8; 5] {
    match ch {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 3, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 2, 2],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        'R' => [6, 5, 6, 5, 5],
        'L' => [4, 4, 4, 4, 7],
        '-' => [0, 0, 7, 0, 0],
        _ => [0; 5],
    }
}

impl Canvas {
    /// `text` in the 3×5 font, `scale` px per (square) dot, centred horizontally at row `y`.
    fn text(&mut self, text: &str, y: i32, scale: i32, rgb: [u8; 3]) {
        let (sx, sy) = (scale, scale);
        let w = dots_wide(text) * sx;
        let x0 = (SIZE as i32 - w) / 2;
        for (k, ch) in text.chars().enumerate() {
            for (row, bits) in glyph(ch).iter().enumerate() {
                for col in 0..3 {
                    if bits & (4 >> col) != 0 {
                        let (x, yy) = (x0 + (k as i32 * 4 + col) * sx, y + row as i32 * sy);
                        self.rect(x, yy, x + sx, yy + sy, rgb, 0xff);
                    }
                }
            }
        }
    }
}

/// Width of `text` in font dots: 3 per glyph plus 1 between glyphs.
fn dots_wide(text: &str) -> i32 {
    (text.chars().count() as i32 * 4 - 1).max(1)
}

/// The biggest square dot size for `text` in a `max_w` × `max_h` px box.
fn fit(text: &str, max_w: i32, max_h: i32) -> i32 {
    (max_w / dots_wide(text)).min(max_h / 5).max(1)
}

/// The battery as text: "100" for one level, or two rows "R100" / "L100" for earbuds
/// (right first, like the window). A missing level is "-". Coloured by the alert thresholds.
pub fn battery_text(level: Option<u8>, buds: Option<(Option<u8>, Option<u8>)>, warn: u8, crit: u8) -> ksni::Icon {
    let mut c = Canvas::new();
    let color = |p: Option<u8>| p.map_or(CYAN, |p| fill_color(p, warn, crit));
    let num = |p: Option<u8>| p.map_or("-".to_string(), |p| p.min(100).to_string());
    match buds {
        Some((left, right)) => {
            // Two rows in 64 px, 4 px apart; one size for both so they line up.
            // "R100" = 15 dots → 4 px; "R85" = 11 dots → 5 px.
            let (top, bottom) = (format!("R{}", num(right)), format!("L{}", num(left)));
            let scale = fit(&top, SIZE as i32, 30).min(fit(&bottom, SIZE as i32, 30));
            let h = 5 * scale;
            let y0 = (SIZE as i32 - (2 * h + 4)) / 2;
            c.text(&top, y0, scale, color(right));
            c.text(&bottom, y0 + h + 4, scale, color(left));
        }
        None => {
            // "100" = 11 dots → 5 px; "48" = 7 dots → 9 px
            let t = num(level);
            let scale = fit(&t, SIZE as i32, SIZE as i32);
            c.text(&t, (SIZE as i32 - 5 * scale) / 2, scale, color(level));
        }
    }
    ksni::Icon { width: SIZE as i32, height: SIZE as i32, data: c.0 }
}

pub fn fill_color(percent: u8, warn: u8, crit: u8) -> [u8; 3] {
    if percent <= crit {
        RED
    } else if percent <= warn {
        AMBER
    } else {
        CYAN
    }
}

/// The app icon (packaging/qtach.svg), rendered at 64 px: shown when no headset reports
/// a battery (none connected, or a wired one).
pub fn app() -> ksni::Icon {
    let tree = resvg::usvg::Tree::from_str(include_str!("../../packaging/qtach.svg"), &Default::default())
        .expect("packaging/qtach.svg parses");
    let mut pixmap = resvg::tiny_skia::Pixmap::new(SIZE as u32, SIZE as u32).unwrap();
    let scale = SIZE as f32 / tree.size().width().max(tree.size().height());
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    // tiny-skia gives premultiplied RGBA; ksni wants straight ARGB.
    let data = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.alpha(), c.red(), c.green(), c.blue()]
        })
        .collect();
    ksni::Icon { width: SIZE as i32, height: SIZE as i32, data }
}

/// `percent` None = unknown (dongle or headset missing): dimmed outline with a magenta X.
pub fn battery(percent: Option<u8>, warn: u8, crit: u8) -> ksni::Icon {
    let mut c = Canvas::new();
    let alpha = if percent.is_some() { 0xff } else { 0x90 };
    c.frame(4, 16, 54, 48, 4, CYAN, alpha);
    c.rect(55, 26, 61, 38, CYAN, alpha); // terminal
    match percent {
        Some(p) => {
            let inner = 50 - 2 * 8; // 10..44 wide area inside the frame
            let w = ((inner as f32) * p.min(100) as f32 / 100.0).round().max(3.0) as i32;
            c.rect(11, 23, 11 + w, 41, fill_color(p, warn, crit), 0xff);
        }
        None => {
            for i in 0..18 {
                for d in 0..3 {
                    c.put(20 + i + d, 23 + i, MAGENTA, 0xff);
                    c.put(38 - i + d, 23 + i, MAGENTA, 0xff);
                }
            }
        }
    }
    ksni::Icon { width: SIZE as i32, height: SIZE as i32, data: c.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_size_and_fill() {
        let i = battery(Some(50), 20, 10);
        assert_eq!(i.data.len(), 64 * 64 * 4);
        let px = |x: usize, y: usize| &i.data[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
        assert_eq!(px(12, 30), &[0xff, 0x00, 0xf0, 0xff]); // cyan fill
        assert_eq!(px(40, 30)[0], 0); // empty part transparent
        assert_eq!(fill_color(15, 20, 10), AMBER);
        assert_eq!(fill_color(10, 20, 10), RED);
    }

    #[test]
    fn app_icon_renders() {
        let i = app();
        assert_eq!(i.data.len(), 64 * 64 * 4);
        assert!(i.data.chunks(4).any(|p| p[0] == 0xff)); // something opaque
        assert_eq!(i.data[0], 0); // transparent corner
    }

    #[test]
    fn text_icon_fits() {
        // widest strings stay inside the 64 px icon (the canvas drops pixels outside it)
        let lit = |i: &ksni::Icon| i.data.chunks(4).filter(|p| p[0] == 0xff).count();
        let one = battery_text(Some(100), None, 20, 10);
        assert_eq!(lit(&one), (8 + 12 + 12) * 25); // dots in "1","0","0" × 5×5 px
        let buds = battery_text(None, Some((Some(100), Some(100))), 20, 10);
        assert!(lit(&buds) > 0);
        let px = |x: usize, y: usize| buds.data[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4].to_vec();
        assert_eq!(px(2, 10), vec![0xff, 0x00, 0xf0, 0xff]); // top-left dot of "R" (rows 20 px + 4 gap, centred)
        assert_eq!((fit("48", 64, 64), fit("R85", 64, 30), fit("R100", 64, 30)), (9, 5, 4));
    }
}

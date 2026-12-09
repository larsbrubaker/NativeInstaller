//! The wizard's optional side-panel look ([`crate::extras::Extras::side_panel`]): a picture down
//! the window's left edge (one per page), the product's mark and name over it, and the page in a
//! column to its right with the product's own colours. Off, the wizard keeps the engine's own look
//! (a header band over the page), pixel for pixel.
//!
//! A product passes its pictures as PNG bytes; they are decoded here with the `png` crate (pure
//! Rust) when the spec is built.

use std::sync::Arc;

pub use agg_gui::Color;

/// The side panel and the page colours that go with it. Every colour is the product's.
#[derive(Debug, Clone)]
pub struct SidePanel {
    /// The panel's width in logical pixels (200, say); the page gets the rest.
    pub width: f64,
    /// The panel's colour behind its picture, on the install's pages.
    pub background: Color,
    /// ... and on the uninstaller's, which are quieter.
    pub remove_background: Color,
    /// The product's mark, at the panel's top left, placed in the panel's coordinates
    /// ([`Picture::at`]); the wordmark sits 8 px right of it, centred on it.
    pub mark: Picture,
    /// The product's name beside the mark, 18 px bold.
    pub wordmark: &'static str,
    pub wordmark_color: Color,
    pub remove_wordmark_color: Color,
    /// The pictures: the welcome page (and the product's own pages), an upgrade's welcome page,
    /// the progress page, the finish page, and every uninstaller page.
    pub welcome: Picture,
    pub upgrade: Picture,
    pub working: Picture,
    pub finished: Picture,
    pub remove: Picture,
    pub colors: PageColors,
}

/// The page's colours beside a side panel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageColors {
    /// The page's title, 22 px bold.
    pub title: Color,
    /// The line under it, 13 px.
    pub subtitle: Color,
    /// The page's sentences, 14 px.
    pub body: Color,
    /// Its secondary notes (and the steps under the progress bar), 13 px.
    pub note: Color,
    /// The line over the buttons.
    pub rule: Color,
    /// The primary button (white text on it) and the progress bar's fill.
    pub accent: Color,
    /// The progress bar's track.
    pub track: Color,
    /// The secondary button's border (it is white, in the body colour).
    pub button_border: Color,
    /// A disabled button, and its text.
    pub disabled: Color,
    pub disabled_text: Color,
}

/// A picture for the side panel: RGBA pixels (straight alpha, row by row from the top), where it
/// is drawn in the panel (logical pixels from the panel's top left; it may reach past the panel,
/// which clips it), and how opaque.
#[derive(Clone, PartialEq)]
pub struct Picture {
    pub rgba: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub x: f64,
    pub y: f64,
    pub draw_width: f64,
    pub draw_height: f64,
    /// 1.0 opaque.
    pub opacity: f64,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Picture({}x{} at {},{} {}x{}, opacity {})",
            self.width,
            self.height,
            self.x,
            self.y,
            self.draw_width,
            self.draw_height,
            self.opacity
        )
    }
}

impl Picture {
    /// A PNG's pixels, drawn at the panel's top left at the PNG's own size until placed.
    pub fn from_png(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().map_err(|e| format!("not a PNG: {e}"))?;
        let size = reader
            .output_buffer_size()
            .ok_or("the PNG is too large to decode")?;
        let mut buf = vec![0; size];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| format!("decoding the PNG: {e}"))?;
        buf.truncate(info.buffer_size());
        let rgba: Vec<u8> = match info.color_type {
            png::ColorType::Rgba => buf,
            png::ColorType::Rgb => buf
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 255])
                .collect(),
            png::ColorType::GrayscaleAlpha => buf
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[0], p[0], p[1]])
                .collect(),
            png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
            png::ColorType::Indexed => return Err("the PNG's palette was not expanded".into()),
        };
        Ok(Self {
            rgba: Arc::new(rgba),
            width: info.width,
            height: info.height,
            x: 0.0,
            y: 0.0,
            draw_width: f64::from(info.width),
            draw_height: f64::from(info.height),
            opacity: 1.0,
        })
    }

    /// Drawn at `x`, `y` (from the panel's top left), `width` by `height`. A picture much larger
    /// than that is shrunk here, once, by averaging, to twice the size drawn (sharp on a 200%
    /// display): the window's own scaling samples only between neighbouring pixels, and a
    /// 1024-pixel mark drawn at 30 would come out ragged.
    pub fn at(mut self, x: f64, y: f64, width: f64, height: f64) -> Self {
        let (w, h) = ((width * 2.0).ceil() as u32, (height * 2.0).ceil() as u32);
        if w > 0 && h > 0 && w < self.width && h < self.height {
            self.rgba = Arc::new(shrink(&self.rgba, self.width, self.height, w, h));
            (self.width, self.height) = (w, h);
        }
        (self.x, self.y, self.draw_width, self.draw_height) = (x, y, width, height);
        self
    }

    /// Drawn this opaque (0.55: a faded picture).
    pub fn with_opacity(mut self, opacity: f64) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        self
    }
}

/// `rgba` (`w` by `h`) shrunk to `nw` by `nh`, each new pixel the alpha-weighted average of the
/// old ones it covers, so a transparent pixel's colour does not bleed into its neighbours.
fn shrink(rgba: &[u8], w: u32, h: u32, nw: u32, nh: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for ny in 0..nh {
        let (y0, y1) = (ny * h / nh, ((ny + 1) * h / nh).max(ny * h / nh + 1));
        for nx in 0..nw {
            let (x0, x1) = (nx * w / nw, ((nx + 1) * w / nw).max(nx * w / nw + 1));
            let mut sum = [0u64; 4];
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = &rgba[((y * w + x) * 4) as usize..][..4];
                    let a = u64::from(p[3]);
                    sum[0] += u64::from(p[0]) * a;
                    sum[1] += u64::from(p[1]) * a;
                    sum[2] += u64::from(p[2]) * a;
                    sum[3] += a;
                }
            }
            let n = u64::from((y1 - y0) * (x1 - x0));
            let a = sum[3];
            let colour = |c: u64| (c + a / 2).checked_div(a).unwrap_or(0) as u8;
            out.extend([
                colour(sum[0]),
                colour(sum[1]),
                colour(sum[2]),
                ((a + n / 2) / n) as u8,
            ]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4x2 PNG: the left half opaque red, the right half transparent.
    fn png_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, 4, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let row = [255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0];
        writer.write_image_data(&[row, row].concat()).unwrap();
        writer.finish().unwrap();
        out
    }

    #[test]
    fn a_png_decodes_to_straight_rgba_and_is_placed() {
        let picture = Picture::from_png(&png_bytes()).unwrap();
        assert_eq!((picture.width, picture.height), (4, 2));
        assert_eq!(&picture.rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(&picture.rgba[8..12], &[0, 0, 0, 0]);
        assert_eq!((picture.draw_width, picture.opacity), (4.0, 1.0));
        let placed = picture.at(-100.0, -40.0, 1.0, 0.5).with_opacity(0.55);
        // Shrunk to twice the size drawn: one red pixel, one clear one.
        assert_eq!((placed.width, placed.height), (2, 1));
        assert_eq!(&placed.rgba[..], &[255, 0, 0, 255, 0, 0, 0, 0]);
        assert_eq!((placed.x, placed.y, placed.opacity), (-100.0, -40.0, 0.55));
        assert!(Picture::from_png(b"not a png").is_err());
    }
}

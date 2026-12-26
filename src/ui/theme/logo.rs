//! mu's logo as a theme wants it: recolored, or a picture of the user's own. Drawn here for the
//! window and for the Windows icon.

use gpui_kit::Rgba;
use image::{Rgba as Px, RgbaImage, imageops};

use super::document::ThemeDocument;
use super::tokens::{Area, Color, Role, Token, Value};
use crate::ui::palette::{OledPalette, wcag_contrast};

/// Side of the logo on the start page while nobody changed it, px.
pub const SIZE: f32 = 36.;
/// Corners while nobody changed them, in percent of the side.
pub const CORNERS: f32 = 22.;
/// Logo pictures are kept this large: enough for the largest Windows icon.
pub const KEEP_SIDE: u32 = 512;
/// The sides in a Windows icon, small to large.
const ICON_SIDES: [u32; 7] = [16, 20, 24, 32, 48, 64, 256];

/// The dot in the accent, or in mu's own red where the accent would not be seen on the letter.
pub fn plain_dot(letter: Rgba, accent: Rgba) -> Rgba {
    if wcag_contrast(letter, accent) < 2.5 { gpui_kit::rgb(0xFF4D6D) } else { accent }
}

/// The tile under a recolored letter. A picture has none until one is chosen.
pub fn plain_ground(p: &OledPalette, picture: bool) -> Rgba {
    Rgba { a: if picture { 0. } else { 1. }, ..p.bg_1 }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Kind {
    Classic,
    Colors,
    Picture(String),
}

/// Everything the drawing depends on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Logo {
    kind: Kind,
    letter: Color,
    dot: Color,
    /// What was chosen to lie under it. `None`: nothing in the window.
    ground: Option<Color>,
    /// Under the letter in the Windows icon, which always needs something.
    icon_ground: Color,
    /// Percent of the side.
    corners: u32,
}

impl Logo {
    pub fn classic() -> Self {
        let [letter, dot, icon_ground] = [0xF2F1EC, 0xFF4D6D, 0x0B0B0D].map(Color::rgb);
        Self { kind: Kind::Classic, letter, dot, ground: None, icon_ground, corners: CORNERS as u32 }
    }

    /// `p`: the palette of the whole app.
    pub fn of(doc: &ThemeDocument, p: &OledPalette) -> Self {
        let own = |r: Role| doc.tokens.get(&Token(Area::Logo, r));
        let color = |r: Role| own(r).and_then(Value::color);
        let kind = match (own(Role::Style).and_then(Value::text), &doc.logo_picture) {
            (Some("colors"), _) => Kind::Colors,
            (Some("picture"), Some(name)) => Kind::Picture(name.clone()),
            _ => Kind::Classic,
        };
        if kind == Kind::Classic {
            return Self::classic();
        }
        let plain = Color::of(plain_ground(p, matches!(kind, Kind::Picture(_))));
        let ground = Some(color(Role::Background).unwrap_or(plain)).filter(|c| c.alpha() > 0.);
        let letter = color(Role::Text).unwrap_or(Color::of(p.ink_1));
        Self {
            kind,
            letter,
            dot: color(Role::Accent).unwrap_or(Color::of(plain_dot(letter.rgba(), p.signal))),
            ground,
            icon_ground: ground.unwrap_or(Color::of(p.ui.base)),
            corners: own(Role::Radius).and_then(Value::number).unwrap_or(CORNERS) as u32,
        }
    }

    /// mu's own logo, untouched.
    pub fn is_classic(&self) -> bool {
        self.kind == Kind::Classic
    }

    /// As it stands in the window. `None` when its picture is missing.
    pub fn draw(&self, side: u32) -> Option<RgbaImage> {
        self.paint(self.source()?, side, self.ground)
    }

    /// As a Windows icon, in each of these sizes.
    pub fn icons(&self, sides: &[u32]) -> Option<Vec<RgbaImage>> {
        let source = self.source()?;
        let ground = if matches!(self.kind, Kind::Picture(_)) { self.ground } else { Some(self.icon_ground) };
        sides.iter().map(|&s| self.paint(source.clone(), s, ground)).collect()
    }

    /// A Windows `.ico` file.
    pub fn ico(&self) -> Option<Vec<u8>> {
        let mut files = Vec::new();
        for img in self.icons(&ICON_SIDES)? {
            let mut png = std::io::Cursor::new(Vec::new());
            img.write_to(&mut png, image::ImageFormat::Png).ok()?;
            files.push((img.width(), png.into_inner()));
        }
        let mut out = vec![0, 0, 1, 0, files.len() as u8, 0];
        let mut at = 6 + 16 * files.len();
        for (side, png) in &files {
            // 0 stands for 256.
            let s = *side as u8;
            out.extend([s, s, 0, 0, 1, 0, 32, 0]);
            out.extend((png.len() as u32).to_le_bytes());
            out.extend((at as u32).to_le_bytes());
            at += png.len();
        }
        files.into_iter().for_each(|(_, png)| out.extend(png));
        Some(out)
    }

    /// The letter in its colors without the empty space around it, or the picture. Premultiplied, so
    /// that making it smaller leaves no fringe.
    fn source(&self) -> Option<RgbaImage> {
        let mut img = match &self.kind {
            Kind::Picture(name) => super::assets::load(name)?,
            _ => {
                let mut img = image::load_from_memory(crate::ui::assets::PNG_MU_LOGO).ok()?.into_rgba8();
                let (l, d) = (self.letter.0.to_be_bytes(), self.dot.0.to_be_bytes());
                let (mut x0, mut y0, mut x1, mut y1) = (img.width(), img.height(), 0, 0);
                for (x, y, p) in img.enumerate_pixels_mut() {
                    let [r, g, _, a] = p.0;
                    if a > 8 {
                        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                    }
                    // The letter is grey, the dot is red: how red a pixel is says how much of the dot it is.
                    let t = (r.saturating_sub(g) as f32 / 150.).min(1.);
                    let part = |i: usize| l[i] as f32 + (d[i] as f32 - l[i] as f32) * t;
                    p.0 = [part(0) as u8, part(1) as u8, part(2) as u8, (a as f32 * part(3) / 255.) as u8];
                }
                imageops::crop_imm(&img, x0, y0, x1.checked_sub(x0)? + 1, y1.checked_sub(y0)? + 1).to_image()
            }
        };
        for p in img.pixels_mut() {
            let a = p.0[3] as u32;
            (0..3).for_each(|i| p.0[i] = (p.0[i] as u32 * a / 255) as u8);
        }
        Some(img)
    }

    fn paint(&self, source: RgbaImage, side: u32, ground: Option<Color>) -> Option<RgbaImage> {
        let side = side.clamp(1, 1024);
        let picture = matches!(self.kind, Kind::Picture(_));
        // The same share of the side as in mu's own logo and icon.
        let room = side as f32 * if picture { 1. } else if ground.is_some() { 0.58 } else { 0.68 };
        let (w, h) = (source.width() as f32, source.height() as f32);
        let by = room / w.max(h);
        let (w, h) = (((w * by).round() as u32).max(1), ((h * by).round() as u32).max(1));
        let small = imageops::resize(&source, w, h, imageops::FilterType::Lanczos3);
        let (left, top) = ((side - w.min(side)) / 2, (side - h.min(side)) / 2);
        // Round corners belong to what is seen as the tile: the ground, else the picture itself.
        let tile = if ground.is_some() { (0, 0, side, side) } else { (left, top, w, h) };
        let round = |x: u32, y: u32| if picture || ground.is_some() { cover(tile, self.corners as f32 / 100., x, y) } else { 1. };
        let g = ground.map_or([0.; 4], |c| {
            let a = c.alpha();
            let [r, g, b, _] = c.0.to_be_bytes();
            [r as f32 * a, g as f32 * a, b as f32 * a, 255. * a]
        });
        Some(RgbaImage::from_fn(side, side, |x, y| {
            let over = (x >= left && y >= top).then(|| small.get_pixel_checked(x - left, y - top)).flatten().map_or([0; 4], |p| p.0);
            // Sharpening can leave a color brighter than its own alpha.
            let a = over[3] as f32;
            let mixed: [f32; 4] = std::array::from_fn(|i| (over[i] as f32).min(a) + g[i] * (1. - a / 255.));
            if mixed[3] < 0.5 {
                return Px([0; 4]);
            }
            let straight = |i: usize| (mixed[i] * 255. / mixed[3]).round().min(255.) as u8;
            Px([straight(0), straight(1), straight(2), (mixed[3] * round(x, y)).round() as u8])
        }))
    }
}

/// How much of the pixel lies inside the rounded tile.
fn cover((l, t, w, h): (u32, u32, u32, u32), corners: f32, x: u32, y: u32) -> f32 {
    let r = w.min(h) as f32 * corners.clamp(0., 0.5);
    let (px, py) = (x as f32 + 0.5 - l as f32, y as f32 + 0.5 - t as f32);
    let dx = (r - px).max(px - (w as f32 - r)).max(0.);
    let dy = (r - py).max(py - (h as f32 - r)).max(0.);
    if r <= 0. { 1. } else { (r - dx.hypot(dy) + 0.5).clamp(0., 1.) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppearanceSettings;

    fn doc(style: &str) -> ThemeDocument {
        let mut d = ThemeDocument::default();
        d.tokens.insert(Token(Area::Logo, Role::Style), Value::Text(style.into()));
        d
    }

    #[test]
    fn a_logo_takes_its_colors_and_corners() {
        let p = OledPalette::from_appearance(&AppearanceSettings::default());
        assert!(Logo::of(&ThemeDocument::default(), &p).is_classic());
        assert!(Logo::of(&doc("picture"), &p).is_classic(), "no picture was chosen yet");
        let mut d = doc("colors");
        for (r, c) in [(Role::Text, 0x00FF00), (Role::Accent, 0x0000FF), (Role::Background, 0xFFFFFF)] {
            d.tokens.insert(Token(Area::Logo, r), Value::Color(Color::rgb(c)));
        }
        d.tokens.insert(Token(Area::Logo, Role::Radius), Value::Number(50.));
        let img = Logo::of(&d, &p).draw(64).unwrap();
        let has = |c: [u8; 4]| img.pixels().any(|p| p.0 == c);
        assert!(has([0, 255, 0, 255]) && has([0, 0, 255, 255]) && has([255, 255, 255, 255]));
        assert_eq!((img.get_pixel(0, 0).0[3], img.get_pixel(32, 1).0[3]), (0, 255), "a circle");
    }

    #[test]
    fn the_windows_icon_holds_every_size() {
        let p = OledPalette::from_appearance(&AppearanceSettings::default());
        let ico = Logo::of(&doc("colors"), &p).ico().unwrap();
        assert_eq!(ico[4] as usize, ICON_SIDES.len());
        for (i, side) in ICON_SIDES.into_iter().enumerate() {
            let e = &ico[6 + i * 16..22 + i * 16];
            let n = |at: usize| u32::from_le_bytes(e[at..at + 4].try_into().unwrap()) as usize;
            let img = image::load_from_memory(&ico[n(12)..n(12) + n(8)]).unwrap();
            assert_eq!((img.width(), img.height()), (side, side));
        }
    }
}

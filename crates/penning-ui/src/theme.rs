use gpui_kit::{Hsla, Rgba, rgb};
use image::DynamicImage;
use image::imageops::FilterType;
use material_colors::color::Rgb;
use material_colors::hct::Hct;
use material_colors::image::extract_color;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
    pub background: Hsla,
    pub bar: Hsla,
    pub panel: Hsla,
    pub field: Hsla,
    pub button: Hsla,
    pub menu: Hsla,
    pub line: Hsla,
    pub edge: Hsla,
    pub switch_off: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub running: Hsla,
    /// Buttons that stop or delete more than one thing.
    pub danger: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub selected: Hsla,
}

impl Default for Colors {
    /// Slate's accent, used for programs without artwork.
    fn default() -> Self {
        Self::with(rgb(0xf0cf94).into(), rgb(0x221a0b).into())
    }
}

pub fn mix(from: Hsla, to: Hsla, part: f32) -> Hsla {
    let (from, to) = (from.to_rgb(), to.to_rgb());
    let between = |from: f32, to: f32| from + (to - from) * part;
    Rgba {
        r: between(from.r, to.r),
        g: between(from.g, to.g),
        b: between(from.b, to.b),
        a: between(from.a, to.a),
    }
    .into()
}

impl Colors {
    fn with(accent: Hsla, on_accent: Hsla) -> Self {
        let color = |hex| rgb(hex).into();
        let background = color(0x0e1013);
        Self {
            background,
            bar: color(0x0a0c0e),
            panel: color(0x14171b),
            field: color(0x14171b),
            button: color(0x1e2228),
            menu: color(0x22262d),
            line: color(0x22262c),
            edge: color(0x3a4048),
            switch_off: color(0x4a5058),
            text: color(0xe6e8eb),
            muted: color(0x9aa1ab),
            running: color(0x7fd69a),
            danger: color(0xf0625a),
            accent,
            on_accent,
            selected: mix(background, accent, 0.15),
        }
    }

    pub fn of(picture: &DynamicImage) -> Self {
        // More pixels take longer and hardly change the result.
        let small = picture.resize(128, 128, FilterType::Lanczos3).into_rgba8();
        let pixels: Vec<Rgb> = small
            .pixels()
            // Ignore the transparent parts of icons.
            .filter(|pixel| pixel[3] > 128)
            .map(|pixel| Rgb::new(pixel[0], pixel[1], pixel[2]))
            .collect();
        // Black and white artwork doesn't suggest a colour.
        let colorful = |pixel: &&Rgb| {
            let parts = [pixel.red, pixel.green, pixel.blue];
            let spread = parts.iter().max().unwrap() - parts.iter().min().unwrap();
            spread > 24
        };
        if pixels.iter().filter(colorful).count() * 50 < pixels.len().max(1) {
            return Self::default();
        }
        let source = Hct::new(extract_color(&pixels));
        let color = |chroma, tone| {
            let c = Rgb::from(Hct::from(source.get_hue(), chroma, tone));
            rgb(u32::from(c.red) << 16 | u32::from(c.green) << 8 | u32::from(c.blue)).into()
        };
        // As strong as the artwork, but light enough to read on a dark
        // background.
        let accent = color(
            source.get_chroma().max(64.),
            source.get_tone().clamp(66., 82.),
        );
        Self::with(accent, color(24., 10.))
    }

    pub fn toward(&self, to: &Self, part: f32) -> Self {
        Self::with(
            mix(self.accent, to.accent, part),
            mix(self.on_accent, to.on_accent, part),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    fn luminance(color: Hsla) -> f32 {
        let color = color.to_rgb();
        let linear = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_whatever_the_picture() {
        let mut all = vec![Colors::default()];
        for pixel in [
            [255, 255, 0],
            [255, 0, 0],
            [0, 0, 255],
            [0, 255, 120],
            [0, 0, 0],
            [255, 255, 255],
            [128, 128, 128],
        ] {
            let picture = RgbImage::from_pixel(8, 8, image::Rgb(pixel));
            all.push(Colors::of(&picture.into()));
        }
        for c in all {
            for (text, ground) in [
                (c.text, c.background),
                (c.text, c.menu),
                (c.text, c.selected),
                (c.muted, c.panel),
                (c.muted, c.menu),
                (c.muted, c.selected),
                (c.running, c.panel),
                (c.on_accent, c.accent),
                (c.accent, c.background),
                (c.accent, c.selected),
            ] {
                let contrast = contrast(text, ground);
                assert!(contrast >= 4.5, "{contrast} in {c:?}");
            }
        }
    }

    #[test]
    fn accents_are_as_strong_as_the_picture() {
        let accent = |pixel| {
            let picture = RgbImage::from_pixel(8, 8, image::Rgb(pixel));
            Colors::of(&picture.into()).accent
        };
        assert!(accent([200, 35, 20]).s > 0.9);
        assert_ne!(accent([200, 35, 20]), accent([20, 35, 200]));
        assert_eq!(accent([128, 128, 128]), Colors::default().accent);
    }

    #[test]
    fn colours_meet_on_the_way() {
        let mixed = |part| {
            let color = mix(rgb(0x0).into(), rgb(0x00ff_8040).into(), part).to_rgb();
            [color.r, color.g, color.b].map(|c| (c * 255.).round())
        };
        assert_eq!(mixed(0.), [0., 0., 0.]);
        assert_eq!(mixed(0.5), [128., 64., 32.]);
        assert_eq!(mixed(1.), [255., 128., 64.]);
    }
}

//! Menu backgrounds share the tiny wallpaper sample already used for text
//! contrast. A style change, clock tick or hover never requests new pixels.
use super::{gfx, Color, MenuBar, MenuMaterial, Paint, Pixmap, PixmapPaint, Transform};
use tiny_skia::{FilterQuality, Rect};

#[cfg(test)]
mod tests;

impl MenuBar {
    pub fn set_material(&mut self, style: MenuMaterial) {
        if self.material == style {
            return;
        }
        self.material = style;
        self.refresh_surface_theme();
        self.end_light();
        self.dirty = true;
        if self.started && self.solid_opt && !self.hidden && style != MenuMaterial::Solid {
            self.poll_covered();
        } else if self.started {
            self.render();
        }
    }

    pub(super) fn refresh_surface_theme(&mut self) {
        if self.material == MenuMaterial::Solid || self.covered {
            let dark = crate::sysctl::system_dark();
            if dark != self.solid_dark {
                self.solid_dark = dark;
                self.dirty = true;
            }
        }
    }

    pub(super) fn text_dark(&self) -> bool {
        !self.over_app
            && if self.material == MenuMaterial::Solid || self.solid_mix >= 0.5 {
                !self.solid_dark
            } else {
                self.dark_text
            }
    }

    // Preserve the original luminance threshold, including its extra row.
    // Store only the soft top edge (typically 128 x 3 BGRA), never the desktop.
    pub(super) fn sample_frost(&mut self, image: &Pixmap, rows: u32) {
        let rows = rows.min(image.height());
        let n = (rows * image.width()) as usize;
        let data = &image.data()[..n * 4];
        let sum: f64 = data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| 0.0722 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.2126 * p[2] as f64)
            .sum();
        self.dark_text = n > 0 && sum / n as f64 / 255.0 > 0.62;
        self.frost = Pixmap::new(image.width(), rows.min(8)).map(|mut strip| {
            let len = strip.data().len();
            strip.data_mut().copy_from_slice(&data[..len]);
            gfx::blur_background(&mut strip, 2.);
            // Compress the luminance range. Even the opposite extreme of a
            // mixed wallpaper must remain legible under a single ink colour.
            let (tint, weight) = if self.dark_text {
                ([255, 253, 251], 146u32)
            } else {
                ([28, 22, 19], 184u32)
            };
            for pixel in strip.data_mut().as_chunks_mut::<4>().0 {
                for (c, shade) in pixel.iter_mut().zip(tint) {
                    let value = *c as u32 * (255 - weight) + shade * weight;
                    *c = ((value * 247 + 32512) / 65025) as u8;
                }
                pixel[3] = 247;
            }
            strip
        });
    }

    pub(super) fn paint_background(&self, dest: &mut Pixmap) {
        if self.over_app {
            // Full-screen video or a game may change brightness every frame.
            dest.fill(Color::from_rgba8(0x1E, 0x1C, 0x1C, 0xEB));
            return;
        }
        let solid = |alpha| {
            let v = if self.solid_dark { 30 } else { 246 };
            Color::from_rgba8(v, v, v, alpha)
        };
        if self.material == MenuMaterial::Solid || self.solid_mix >= 1. {
            dest.fill(solid(255));
            return;
        }
        let fade = (self.solid_mix * 255.).round().max(1.) as u8;
        if self.material == MenuMaterial::Original {
            // Alpha 1 preserves hit testing on the otherwise clear strip.
            dest.fill(if self.solid_mix > 0. {
                solid(fade)
            } else {
                Color::from_rgba8(0, 0, 0, 1)
            });
            return;
        }
        let (w, h) = (dest.width() as f32, dest.height() as f32);
        if let (MenuMaterial::Frosted, Some(sample)) = (self.material, &self.frost) {
            let scale =
                Transform::from_scale(w / sample.width() as f32, h / sample.height() as f32);
            let paint = PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..Default::default()
            };
            dest.draw_pixmap(0, 0, sample.as_ref(), &paint, scale, None);
        } else {
            // Use a real translucent layer for Sheer or when the wallpaper
            // isn't available. No background snapshot is needed during reveal.
            dest.fill(if self.dark_text {
                Color::from_rgba8(255, 253, 251, 158)
            } else {
                Color::from_rgba8(20, 16, 13, 165)
            });
        }
        let mut paint = Paint::default();
        if self.dark_text {
            paint.set_color_rgba8(18, 11, 6, 35);
        } else {
            paint.set_color_rgba8(255, 255, 255, 29);
        }
        // One physical pixel, including at fractional DPI.
        if let Some(edge) = Rect::from_xywh(0., h - 1., w, 1.) {
            dest.fill_rect(edge, &paint, Transform::identity(), None);
        }
        if self.solid_mix > 0. {
            paint.set_color(solid(fade));
            if let Some(area) = Rect::from_xywh(0., 0., w, h) {
                dest.fill_rect(area, &paint, Transform::identity(), None);
            }
        }
    }
}

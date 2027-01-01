use super::*;
use egui::{TextureHandle, TextureOptions};
use std::sync::{Arc, OnceLock};

pub(super) struct Sheet {
    texture: TextureHandle,
    cols: usize,
    rows: usize,
    /// The height of a picture and of its middle above the ground, in metres. For what [`Self::stand`] draws.
    tall: f32,
    middle: f32,
}

impl Sheet {
    /// `cell` without the half texel at its rim, where the filter blends in the picture next to it.
    fn inside(&self, cell: Rect) -> Rect {
        cell.shrink2(Vec2::splat(0.5) / self.texture.resolution_vec2())
    }

    fn load(ctx: &egui::Context, name: &str, bytes: &[u8], cols: usize, rows: usize) -> Self {
        let image = image::load_from_memory(bytes).expect("embedded stroll artwork").into_rgba8();
        let size = [image.width() as usize, image.height() as usize];
        let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &image);
        Self { texture: ctx.load_texture(name, pixels, TextureOptions::LINEAR), cols, rows, tall: 1.0, middle: 0.0 }
    }

    pub(super) fn draw(&self, painter: &Painter, rect: Rect, dark: f32, frame: usize, flip: bool, tint: Color32) {
        self.exposures(dark, frame, flip, tint, |uv, color| {
            painter.image(self.texture.id(), rect, uv, color);
        });
    }

    /// Draws the picture on a grid of `cols` by `rows`. `place` gets the parts of its width and height, from
    /// the top left, and returns the point and how much of the colour stays there.
    pub(super) fn draw_bent(
        &self,
        painter: &Painter,
        (cols, rows): (u32, u32),
        dark: f32,
        frame: usize,
        tint: Color32,
        place: impl Fn(f32, f32) -> (Pos2, f32),
    ) {
        self.exposures(dark, frame, false, tint, |uv, color| {
            let mut mesh = mesh_for((cols + 1) * (rows + 1), cols * rows * 2);
            mesh.texture_id = self.texture.id();
            for row in 0..=rows {
                for col in 0..=cols {
                    let (u, v) = (col as f32 / cols as f32, row as f32 / rows as f32);
                    let (pos, stays) = place(u, v);
                    let uv = Pos2::new(egui::lerp(uv.left()..=uv.right(), u), egui::lerp(uv.top()..=uv.bottom(), v));
                    mesh.vertices.push(egui::epaint::Vertex { pos, uv, color: color.gamma_multiply(stays) });
                }
            }
            for row in 0..rows {
                for col in 0..cols {
                    let a = row * (cols + 1) + col;
                    mesh.add_triangle(a, a + 1, a + cols + 1);
                    mesh.add_triangle(a + 1, a + cols + 1, a + cols + 2);
                }
            }
            painter.add(Shape::mesh(mesh));
        });
    }

    /// Lays the outline of the picture on the ground as a shadow. `corner` places the parts of its width
    /// and height.
    pub(super) fn shade(&self, painter: &Painter, frame: usize, flip: bool, alpha: f32, corner: impl Fn(f32, f32) -> Pos2) {
        // Black takes only the outline from the picture, and that is the same in each exposure.
        let ink = Color32::from_black_alpha((alpha * 255.0) as u8);
        self.exposures(0.0, frame, flip, ink, |uv, color| {
            let mut mesh = mesh_for(4, 2);
            mesh.texture_id = self.texture.id();
            for (u, v, uv) in [(0.0, 0.0, uv.left_top()), (1.0, 0.0, uv.right_top()), (0.0, 1.0, uv.left_bottom()), (1.0, 1.0, uv.right_bottom())] {
                mesh.vertices.push(egui::epaint::Vertex { pos: corner(u, v), uv, color });
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(1, 2, 3);
            painter.add(Shape::mesh(mesh));
        });
    }

    /// Draws something that stands on the ground at `foot`, where a metre takes `scale` points. Returns the
    /// space of the whole picture.
    pub(super) fn stand(&self, painter: &Painter, foot: Pos2, scale: f32, dark: f32, frame: usize, flip: bool) -> Rect {
        let size = Vec2::new(self.tall * self.aspect(), self.tall) * scale;
        let rect = Rect::from_center_size(foot - Vec2::new(0.0, self.middle * scale), size);
        self.draw(painter, rect, dark, frame, flip, Color32::WHITE);
        rect
    }

    /// Says how many metres a picture is high, and how high its middle is above the ground.
    fn sized(mut self, tall: f32, middle: f32) -> Self {
        (self.tall, self.middle) = (tall, middle);
        self
    }

    /// The width of one picture in parts of its height.
    fn aspect(&self) -> f32 {
        let size = self.texture.resolution_vec2();
        (size.x / self.cols as f32) / (size.y / (3 * self.rows) as f32)
    }

    /// Calls `paint` with the part of the texture and the colour of each exposure that `dark` needs.
    fn exposures(&self, dark: f32, frame: usize, flip: bool, tint: Color32, mut paint: impl FnMut(Rect, Color32)) {
        let lighting = dark * 2.0;
        let cell = Vec2::new(1.0 / self.cols as f32, 1.0 / (3 * self.rows) as f32);
        let x = (frame % self.cols) as f32 * cell.x;
        // All three exposures share a mask. Apply it once, then add the second exposure's RGB.
        for (i, weight) in [1.0 - lighting.fract(), lighting.fract()].into_iter().enumerate() {
            if weight == 0.0 {
                continue;
            }
            let y = (frame / self.cols) as f32 * cell.y + (lighting.floor() + i as f32) / 3.0;
            let mut uv = self.inside(Rect::from_min_size(Pos2::new(x, y), cell));
            if flip {
                std::mem::swap(&mut uv.min.x, &mut uv.max.x);
            }
            let [r, g, b, _] = tint.gamma_multiply(weight).to_array();
            let color = Color32::from_rgba_premultiplied(r, g, b, if i == 0 { tint.a() } else { 0 });
            paint(uv, color);
        }
    }
}

pub(super) struct Art {
    pub coast: Sheet,
    pub promenade: Sheet,
    pub palms: Sheet,
    pub clouds: Sheet,
    pub boat: Sheet,
    pub coats: Sheet,
    pub limbs: Sheet,
    pub heads: Sheet,
    /// 8 pictures of a cat that sits, 8 of one that walks, and 2 of one that sleeps.
    pub cat: Sheet,
    /// 8 pictures of a dog that runs and 4 of one that sits.
    pub dog: Sheet,
    /// A pigeon on the ground, one in flight and a gull in flight, 6 pictures each.
    pub birds: Sheet,
    pub dolphin: Sheet,
    pub balloon: Sheet,
    /// 6 pictures of a guitarist, and 2 of the one who sells ice cream.
    pub folk: Sheet,
    pub icecream: Sheet,
}

pub(super) fn load(ctx: &egui::Context) -> Arc<OnceLock<Art>> {
    let cache = Arc::new(OnceLock::new());
    let result = cache.clone();
    let ctx = ctx.clone();
    let decode = move || {
        macro_rules! sheet {
            ($name:literal, $cols:literal, $rows:literal) => {
                Sheet::load(&ctx, $name, include_bytes!(concat!("../../../assets/stroll/", $name, ".webp")), $cols, $rows)
            };
        }
        let art = Art {
            coast: sheet!("coast", 1, 1),
            promenade: sheet!("promenade", 1, 1),
            palms: sheet!("palms", 2, 1),
            clouds: sheet!("clouds", 1, 4),
            boat: sheet!("boat", 1, 1),
            coats: sheet!("coats", 9, 3),
            limbs: sheet!("limbs", 9, 3),
            heads: sheet!("heads", 6, 1),
            cat: sheet!("cat", 6, 3).sized(1.45, 0.42),
            dog: sheet!("dog", 6, 2).sized(1.35, 0.44),
            birds: sheet!("birds", 6, 3).sized(0.86, 0.22),
            dolphin: sheet!("dolphin", 3, 1).sized(1.35, 0.0),
            balloon: sheet!("balloon", 1, 1).sized(4.7, 0.0),
            folk: sheet!("folk", 4, 2).sized(1.75, 0.76),
            icecream: sheet!("icecream", 1, 1).sized(0.42, 0.0),
        };
        let _ = result.set(art);
        ctx.request_repaint();
    };
    // Headless tests dispatch clicks without waiting for a repaint.
    if cfg!(test) {
        decode();
    } else {
        std::thread::spawn(decode);
    }
    cache
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_does_not_blend_with_its_neighbour_in_the_sheet() {
        let ctx = egui::Context::default();
        let pixels = egui::ColorImage::filled([20, 60], Color32::WHITE);
        let sheet = Sheet { texture: ctx.load_texture("sheet", pixels, TextureOptions::LINEAR), cols: 2, rows: 1, tall: 1.0, middle: 0.0 };
        let cell = Rect::from_min_size(Pos2::new(0.5, 1.0 / 3.0), Vec2::new(0.5, 1.0 / 3.0));
        let uv = sheet.inside(cell);
        // The outermost samples hit the middle of the first and the last texel.
        for (at, texel) in [(uv.left() * 20.0, 10.5), (uv.right() * 20.0, 19.5), (uv.top() * 60.0, 20.5), (uv.bottom() * 60.0, 39.5)] {
            assert!((at - texel).abs() < 1e-3, "{at} instead of {texel}");
        }
    }
}

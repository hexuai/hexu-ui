//! Registered lighting plates and an alpha atlas. Only textured quads, light
//! meshes and labels change on each frame, including on the WebGL renderer.
use super::floorplan::{Room, SIZE};
use super::sim::{Activity, Agent, Roster, Status};
use crate::theme::{GlassKind, Palette, ui_font};
use egui::{
    Align2, Color32, Mesh, Painter, Pos2, Rect, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2, pos2, vec2,
};
use fastframe_fonts::Weight;
use std::sync::{Arc, OnceLock};

const INK: Color32 = Color32::from_rgb(17, 24, 45);
const AMBER: Color32 = Color32::from_rgb(255, 200, 72);
const MINT: Color32 = Color32::from_rgb(104, 248, 180);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Light {
    Day,
    Dusk,
    Midnight,
}

impl Light {
    fn choose(p: &Palette, hour: i8) -> Self {
        match p.glass.map(|g| g.kind) {
            Some(GlassKind::VistaAero) => Self::Midnight,
            Some(GlassKind::LiquidGlass) => Self::Day,
            None if p.high_contrast && p.dark => Self::Midnight,
            None if p.high_contrast => Self::Day,
            None if (7..17).contains(&hour) => Self::Day,
            None if !(5..20).contains(&hour) => Self::Midnight,
            _ => Self::Dusk,
        }
    }

    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Day => include_bytes!("../../../assets/office/day.webp"),
            Self::Dusk => include_bytes!("../../../assets/office/studio.webp"),
            Self::Midnight => include_bytes!("../../../assets/office/night.webp"),
        }
    }
}

struct Sheets {
    floor: TextureHandle,
    agents: TextureHandle,
}

pub(super) struct Art {
    key: (Light, bool),
    sheets: Arc<OnceLock<Sheets>>,
}

impl Art {
    pub fn ready(&self) -> bool {
        self.sheets.get().is_some()
    }

    pub fn load(ctx: &egui::Context, p: &Palette, hour: i8, slot: &mut Option<Self>) {
        let key = (Light::choose(p, hour), p.classic_controls());
        if slot.as_ref().is_some_and(|art| art.key == key) {
            return;
        }
        let sheets = Arc::new(OnceLock::new());
        let target = Arc::downgrade(&sheets);
        *slot = Some(Self { key, sheets });
        let ctx = ctx.clone();
        let decode = move || {
            let read = |bytes: &[u8]| {
                let img = image::load_from_memory(bytes).expect("office atlas").into_rgba8();
                egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img)
            };
            let floor = read(key.0.bytes());
            if target.strong_count() == 0 {
                return;
            }
            let agents = read(include_bytes!("../../../assets/office/agents.webp"));
            if let Some(slot) = target.upgrade() {
                let opts = if key.1 { TextureOptions::NEAREST } else { TextureOptions::LINEAR };
                let _ = slot.set(Sheets {
                    floor: ctx.load_texture("office-floor", floor, opts),
                    agents: ctx.load_texture("office-crew", agents, opts),
                });
                ctx.request_repaint();
            }
        };
        #[cfg(any(target_arch = "wasm32", test, feature = "bench"))]
        decode();
        #[cfg(not(any(target_arch = "wasm32", test, feature = "bench")))]
        std::thread::spawn(decode);
    }
}

impl Activity {
    fn color(self) -> Color32 {
        match self {
            Self::Shell => MINT,
            Self::Edit => Color32::from_rgb(255, 152, 131),
            Self::Read => Color32::from_rgb(122, 223, 255),
            Self::Web => Color32::from_rgb(170, 183, 255),
            Self::Delegate => Color32::from_rgb(255, 170, 235),
            Self::Think => Color32::from_rgb(255, 227, 154),
        }
    }
}

pub(super) struct Stage {
    pub rect: Rect,
    pub clip: Rect,
    pub t: f32,
    pub now: f64,
    pub scale: f32,
}

impl Stage {
    pub fn new(clip: Rect, zoom: bool, pan: &mut Vec2, t: f32, now: f64) -> Self {
        let scale = (clip.width() / SIZE.x).min(clip.height() / SIZE.y);
        let scale = if zoom { (scale * 1.7).max(0.84) } else { scale };
        let extent = ((SIZE * scale - clip.size()) * 0.5).max(Vec2::ZERO);
        *pan = pan.clamp(-extent, extent);
        let rect = Rect::from_center_size(clip.center() + *pan, SIZE * scale);
        Self { rect, clip, t, now, scale }
    }

    pub fn point(&self, p: Pos2) -> Pos2 {
        self.rect.min + p.to_vec2() * self.scale
    }

    fn glow(&self, painter: &Painter, at: Pos2, size: Vec2, color: Color32) {
        let mut mesh = Mesh::default();
        let center = self.point(at);
        mesh.colored_vertex(center, color);
        for n in 0..16 {
            let angle = n as f32 * std::f32::consts::TAU / 16.;
            mesh.colored_vertex(center + Vec2::angled(angle) * size * self.scale, Color32::TRANSPARENT);
            mesh.add_triangle(0, n + 1, 1 + (n + 1) % 16);
        }
        painter.add(mesh);
    }

    pub fn background(&self, painter: &Painter, art: &Art, p: &Palette, roster: &Roster, online: bool) {
        let Some(sheets) = art.sheets.get() else { return };
        let tint = if p.dark && art.key.0 == Light::Day { Color32::from_rgb(209, 216, 243) } else { Color32::WHITE };
        painter.image(sheets.floor.id(), self.rect, Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)), tint);
        if let Some(glass) = p.glass {
            let window = Rect::from_min_max(self.point(pos2(165., 7.)), self.point(pos2(1000., 118.)));
            let pane = painter.with_clip_rect(window.intersect(painter.clip_rect()));
            if glass.kind == GlassKind::VistaAero {
                for i in 0..26 {
                    let x = 170. + i as f32 * 34.;
                    let y = 44. + 21. * (x * 0.012 + self.t * 0.43).sin();
                    self.glow(&pane, pos2(x, y), vec2(89., 49.), Color32::from_rgba_unmultiplied(64, 255, 206, 44));
                }
            } else {
                pane.rect_filled(window, 0., Color32::from_white_alpha(57));
                for i in 0..14 {
                    let x = 184. + i as f32 * 60.;
                    self.glow(&pane, pos2(x, 112.), vec2(105., 49.), Color32::from_white_alpha(65));
                }
            }
        }
        for (i, x) in [228., 608., 970., 1162., 1478.].into_iter().enumerate() {
            let intensity = 50. + 10. * (self.t * 1.4 + i as f32).sin();
            self.glow(
                painter,
                pos2(x, 66.),
                Vec2::splat(66.),
                Color32::from_rgba_unmultiplied(255, 205, 90, intensity as u8),
            );
        }
        // Three independent telemetry channels: connection, running turns, tools.
        for (rack, count) in [usize::from(online) * 7, roster.counts[0], roster.tools].into_iter().enumerate() {
            let x = 1320. + rack as f32 * 107.;
            let color = if !online {
                Color32::LIGHT_RED
            } else if rack == 2 {
                AMBER
            } else {
                MINT
            };
            for row in 0..7 {
                let y = 787. - row as f32 * 20.;
                let active = row < count && ((self.t * 5.) as usize + row * 7 + rack) % 13 != 0;
                let lit = if active { color } else { INK };
                painter.rect_filled(
                    Rect::from_center_size(self.point(pos2(x, y)), vec2(42., 4.) * self.scale),
                    1.,
                    lit,
                );
                if active {
                    self.glow(painter, pos2(x, y), vec2(32., 11.), color.gamma_multiply(0.36));
                }
            }
        }
        for a in &roster.visible {
            if a.walk.seat.room == Room::Engineering {
                let midpoint = a.walk.seat.at() - vec2(0., 135.);
                let c = a.activity.color();
                self.glow(painter, midpoint, vec2(145., 75.), c.gamma_multiply(0.25));
                for line in 0..6 {
                    let x = if line < 3 { -74. } else { 17. };
                    let y = 12. * ((line % 3) as f32 - 1.);
                    let start = self.point(midpoint + vec2(x, y));
                    let width = 15. + ((self.t * 37. + a.phase + line as f32 * 19.) % 45.);
                    painter.line_segment(
                        [start, start + vec2(width * self.scale, 0.)],
                        Stroke::new((2.5 * self.scale).max(1.), c),
                    );
                }
            }
        }
    }

    pub fn link(&self, painter: &Painter, from: Pos2, to: Pos2) {
        let path = |p: f32| self.point(from.lerp(to, p) - vec2(0., 55. + (p * std::f32::consts::PI).sin() * 52.));
        painter.add(egui::Shape::line(
            (0..=16).map(|n| path(n as f32 / 16.)).collect(),
            Stroke::new(1.5, Color32::from_white_alpha(152)),
        ));
        painter.circle_filled(path((self.t * 0.65).fract()), 3., MINT);
    }

    pub fn actor(&self, painter: &Painter, art: &Art, a: &mut Agent) {
        let Some(sheets) = art.sheets.get() else { return };
        let at = self.point(a.walk.at);
        let scale = self.scale;
        let phase = a.phase + self.t;
        let bob = if a.walk.moving() { (phase * 16.).sin().abs() * 6. } else { (phase * 2.).sin() * 1.8 };
        let side = 142. * scale;
        let rect = Rect::from_center_size(at - vec2(0., side * 0.45 + bob * scale), Vec2::splat(side));
        a.hit = Rect::from_center_size(rect.center(), vec2((side * 0.76).max(24.), side.max(26.))).intersect(self.clip);
        if !painter.is_visible() || !rect.intersects(self.clip) {
            return;
        }
        self.glow(painter, a.walk.at, vec2(68., 17.), Color32::from_black_alpha(205));
        let pose = a.pose(self.t, self.now);
        let cell = vec2(0.25, 1. / 12.);
        let origin = pos2((pose % 4) as f32 * cell.x, (a.character * 4 + pose / 4) as f32 * cell.y);
        let mut uv = Rect::from_min_size(origin, cell).shrink2(cell / 288.);
        if (a.walk.moving() && a.walk.left)
            || (!a.walk.moving() && a.walk.seat.room == Room::Conference && a.walk.seat.index % 2 == 1)
        {
            std::mem::swap(&mut uv.min.x, &mut uv.max.x);
        }
        painter.image(sheets.agents.id(), rect, uv, Color32::WHITE);
        if scale < 0.33 && a.status == Status::Working {
            return;
        }
        let (text, color) = match a.status {
            Status::Done => ("✓", MINT),
            Status::Input => ("!", AMBER),
            Status::Working => (a.activity.label(), a.activity.color()),
            Status::Idle => return,
        };
        let size = (scale * 17.).clamp(10., 14.);
        let galley = painter.layout_no_wrap(text.into(), ui_font(Weight::SemiBold, size), INK);
        let label_size = galley.size() + vec2(12., 5.);
        let badge = Rect::from_center_size(rect.center_top() + vec2(side * 0.29, side * 0.15), label_size);
        painter.rect_filled(badge, 7., color);
        painter.rect_stroke(badge, 7., Stroke::new(1.4, INK), StrokeKind::Outside);
        painter.galley(
            Align2::CENTER_CENTER.anchor_rect(Rect::from_min_size(badge.center(), galley.size())).min,
            galley,
            INK,
        );
        a.hit = a.hit.union(badge).intersect(self.clip);
    }
}

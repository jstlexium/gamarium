//! Décor du thème Noël : neige, guirlande, bonnet, affiches enneigées.

use eframe::egui::{
    Color32, Context, Id, LayerId, Order, Painter, Pos2, Rect, Shape, Stroke, epaint::EllipseShape,
    pos2, vec2,
};
use std::time::Duration;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
};

const BULBS: [Color32; 4] = [
    Color32::from_rgb(0xff, 0x4d, 0x5a),
    Color32::from_rgb(0xff, 0xd2, 0x4d),
    Color32::from_rgb(0x47, 0xd9, 0x82),
    Color32::from_rgb(0x66, 0xb3, 0xff),
];
const SNOW: Color32 = Color32::from_rgb(0xf4, 0xf8, 0xfb);
const SWAG: f32 = 45.0;

/// Au-dessus des pages, sous les menus. Ne capte pas la souris.
fn layer(ctx: &Context) -> Painter {
    ctx.layer_painter(LayerId::new(Order::Middle, Id::unique("noel")))
}

/// Réglage Windows « Effets d'animation ».
pub fn animations_enabled() -> bool {
    let mut enabled: i32 = 1;
    // SAFETY: cette action écrit un BOOL dans le pointeur fourni.
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0);
    }
    enabled != 0
}

/// Neige sur toute la fenêtre, guirlande en haut de `page`.
pub fn paint(ctx: &Context, page: Rect) {
    let painter = layer(ctx);
    if !animations_enabled() {
        return garland(&painter, page, 0.0);
    }
    let (time, focused) = ctx.input(|i| (i.time, i.focused));
    garland(&painter, page, time);
    snow(&painter, ctx.content_rect(), time);
    // Fenêtre en arrière-plan : décor figé, rien n'est pris au jeu lancé.
    if focused {
        ctx.request_repaint_after(Duration::from_millis(33));
    }
}

/// Valeur fixe entre 0 et 1, propre au flocon `i`.
fn random(i: usize, salt: f64) -> f64 {
    ((i as f64 * 12.9898 + salt * 78.233).sin() * 43758.5453).rem_euclid(1.0)
}

fn flake(i: usize, area: Rect, time: f64) -> Pos2 {
    let fall = f64::from(area.height()) + 12.0;
    let y = (random(i, 1.0) * fall + time * (18.0 + 42.0 * random(i, 2.0))).rem_euclid(fall) - 6.0;
    let drift = (time * 0.7 + random(i, 3.0) * std::f64::consts::TAU).sin() * 20.0;
    let x = random(i, 4.0) * f64::from(area.width()) + drift;
    area.min + vec2(x as f32, y as f32)
}

fn snow(painter: &Painter, area: Rect, time: f64) {
    let count = ((area.area() / 9000.0) as usize).min(150);
    for i in 0..count {
        let radius = 0.8 + 2.0 * random(i, 5.0) as f32;
        let color = SNOW.gamma_multiply(0.3 + 0.5 * random(i, 6.0) as f32);
        painter.circle_filled(flake(i, area, time), radius, color);
    }
}

fn garland(painter: &Painter, page: Rect, time: f64) {
    let painter = painter.with_clip_rect(page);
    let lit = (time / 0.8) as usize % 2;
    let wire = Stroke::new(1.6, Color32::from_rgb(0x2c, 0x55, 0x42));
    for i in 0..(page.width() / SWAG).ceil() as usize {
        let left = page.left() + i as f32 * SWAG;
        let points: Vec<Pos2> = (0..=8)
            .map(|p| {
                let t = p as f32 / 8.0;
                pos2(left + SWAG * t, page.top() + 1.0 + 20.0 * t * (1.0 - t))
            })
            .collect();
        painter.add(Shape::line(points, wire));
        let bulb = pos2(left + SWAG / 2.0, page.top() + 13.0);
        let color = BULBS[i % BULBS.len()];
        let on = i % 2 == lit;
        if on {
            painter.circle_filled(bulb, 12.0, color.gamma_multiply(0.12));
            painter.circle_filled(bulb, 8.0, color.gamma_multiply(0.2));
        }
        let socket = Rect::from_center_size(bulb - vec2(0.0, 6.0), vec2(4.0, 3.0));
        painter.rect_filled(socket, 1, Color32::from_rgb(0xb9, 0xa4, 0x6a));
        let color = if on {
            color
        } else {
            color.lerp_to_gamma(Color32::BLACK, 0.45)
        };
        painter.add(EllipseShape::filled(bulb, vec2(3.4, 4.8), color));
    }
}

/// Bonnet penché sur la première lettre d'un titre, `at` étant son coin haut gauche.
pub fn hat(ctx: &Context, at: Pos2) {
    let painter = layer(ctx);
    let [left, right, tip] = [vec2(-4.0, 11.0), vec2(12.0, 5.0), vec2(-7.0, -7.0)].map(|v| at + v);
    let red = Color32::from_rgb(0xe2, 0x3b, 0x45);
    painter.add(Shape::convex_polygon(
        vec![left, tip, right],
        red,
        Stroke::NONE,
    ));
    painter.line_segment([left, right], Stroke::new(5.0, SNOW));
    for (center, radius) in [(left, 2.5), (right, 2.5), (tip, 3.2)] {
        painter.circle_filled(center, radius, SNOW);
    }
}

/// Neige posée sur le bord haut d'une affiche.
pub fn snow_cap(painter: &Painter, cover: Rect) {
    let count = (cover.width() / 11.0) as usize;
    let step = cover.width() / count as f32;
    for i in 0..count {
        let center = cover.min + vec2((i as f32 + 0.5) * step, 0.0);
        let radius = vec2(step * 0.75, 3.5 + 4.0 * random(i, 7.0) as f32);
        // Les bouts restent dans l'affiche.
        let radius = if i == 0 || i == count - 1 {
            vec2(step * 0.5, 3.5)
        } else {
            radius
        };
        painter.add(EllipseShape::filled(center, radius, SNOW));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flakes_stay_in_window() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 760.0));
        for i in 0..150 {
            for time in [0.0, 3.7, 90_000.0] {
                assert!(area.expand(21.0).contains(flake(i, area, time)));
            }
        }
        assert_ne!(flake(0, area, 0.0), flake(0, area, 1.0));
    }
}

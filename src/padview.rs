//! Manette dessinée : on clique sur un bouton, ou on appuie dessus en vrai, pour le régler.

use crate::mapping::{self, Capture, Captured, Input};
use crate::pad;
use crate::theme::{self, Theme};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Mesh, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2, vec2,
};
use std::time::{Duration, Instant};

/// Taille du dessin avant mise à l'échelle.
pub const SIZE: Vec2 = vec2(940.0, 408.0);
/// Milieu de la coque.
const CENTER: Vec2 = vec2(470.0, 208.0);
const CARD: Vec2 = vec2(206.0, 40.0);

enum Form {
    /// Demi-épaisseur, début et fin en largeur, distance au-dessus de la coque. LT, LB, RT, RB.
    Band(f32, f32, f32, f32),
    Stick(Vec2),
    Cross(Vec2),
    /// A, B, X, Y.
    Button(Vec2),
    /// Back et Start.
    Small(Vec2),
}

impl Form {
    /// Ligne du milieu d'une bande, ou centre répété.
    fn points(&self) -> [Vec2; 13] {
        match *self {
            Form::Band(half, from, to, gap) => {
                let top = curve(&TOP);
                std::array::from_fn(|i| {
                    let x = from + (to - from) * i as f32 / 12.0;
                    vec2(x, height(&top, -x.abs()) - gap - half)
                })
            }
            Form::Stick(c) | Form::Cross(c) | Form::Button(c) | Form::Small(c) => [c; 13],
        }
    }

    fn half(&self) -> f32 {
        match *self {
            Form::Band(half, ..) => half,
            Form::Stick(_) => 37.0,
            Form::Cross(_) => 37.0,
            Form::Button(_) => 17.0,
            Form::Small(_) => 12.0,
        }
    }
}

/// Un bouton, un stick ou la croix : une case et une place sur le dessin.
pub struct Spot {
    pub name: &'static str,
    /// Entrées de `pad::held` : une seule, ou haut, bas, gauche, droite, puis clic.
    pub inputs: &'static [usize],
    card: Vec2,
    form: Form,
}

/// `row` : hauteur de la case, en nombre de cases.
const fn spot(
    name: &'static str,
    inputs: &'static [usize],
    left: bool,
    row: f32,
    form: Form,
) -> Spot {
    let x = if left { 0.0 } else { SIZE.x - CARD.x };
    Spot {
        name,
        inputs,
        card: vec2(x, row * 48.0),
        form,
    }
}

#[rustfmt::skip]
pub static SPOTS: [Spot; 13] = [
    spot("LT", &[14], true, 0.0, Form::Band(14.0, -146.0, -100.0, 44.0)),
    spot("LB", &[8], true, 1.0, Form::Band(11.0, -162.0, -76.0, 10.0)),
    spot("Stick gauche", &[16, 17, 18, 19, 6], true, 2.33, Form::Stick(vec2(-122.0, -24.0))),
    spot("Croix", &[10, 11, 12, 13], true, 3.33, Form::Cross(vec2(-62.0, 36.0))),
    spot("Back", &[4], true, 4.67, Form::Small(vec2(-32.0, -40.0))),
    spot("RT", &[15], false, 0.0, Form::Band(14.0, 100.0, 146.0, 44.0)),
    spot("RB", &[9], false, 1.0, Form::Band(11.0, 76.0, 162.0, 10.0)),
    spot("Y", &[3], false, 2.33, Form::Button(vec2(122.0, -58.0))),
    spot("X", &[2], false, 3.33, Form::Button(vec2(88.0, -24.0))),
    spot("B", &[1], false, 4.33, Form::Button(vec2(156.0, -24.0))),
    spot("A", &[0], false, 5.33, Form::Button(vec2(122.0, 10.0))),
    spot("Stick droit", &[20, 21, 22, 23, 7], false, 6.67, Form::Stick(vec2(58.0, 38.0))),
    spot("Start", &[5], false, 7.67, Form::Small(vec2(32.0, -40.0))),
];

/// Case qui contient cette entrée.
pub fn spot_of(input: usize) -> &'static Spot {
    SPOTS
        .iter()
        .find(|s| s.inputs.contains(&input))
        .unwrap_or(&SPOTS[0])
}

/// Sens d'un stick ou de la croix. Vide pour un bouton seul.
pub fn way(input: usize) -> &'static str {
    let spot = spot_of(input);
    let place = spot.inputs.iter().position(|i| *i == input).unwrap_or(0);
    if spot.inputs.len() == 1 {
        return "";
    }
    ["Haut", "Bas", "Gauche", "Droite", "Clic"][place]
}

/// Texte de la case : un nom, ou les quatre sens puis le clic. `None` : rien ne s'y règle.
pub fn summary(
    spot: &Spot,
    accepts: impl Fn(usize) -> bool,
    label: impl Fn(usize) -> String,
    whole: impl Fn(&[usize]) -> Option<&'static str>,
) -> Option<String> {
    if !spot.inputs.iter().any(|i| accepts(*i)) {
        return None;
    }
    let &[up, down, left, right, ref click @ ..] = spot.inputs else {
        return Some(label(spot.inputs[0]));
    };
    let mut parts = match whole(&[up, down, left, right]) {
        Some(name) => vec![name.to_string()],
        None => [up, left, down, right].map(&label).to_vec(),
    };
    let click = click.iter().map(|i| label(*i)).filter(|l| !l.is_empty());
    parts.extend(click.map(|l| format!("· clic {l}")));
    parts.retain(|part| !part.is_empty());
    Some(parts.join(" "))
}

/// Bouton choisi, et ce qui était enfoncé à l'image précédente.
#[derive(Default)]
pub struct State {
    pub selected: Option<usize>,
    /// `None` : rien n'a encore été lu, ce qui est déjà enfoncé ne compte pas.
    held: Option<u32>,
    capture: Option<Capture>,
    /// Aucune manette à cette heure. Interroger une prise vide est lent.
    missing: Option<Instant>,
}

impl State {
    /// Choisit le bouton qui vient d'être enfoncé sur la vraie manette.
    pub fn follow_pad(&mut self, ctx: &egui::Context, accepts: impl Fn(usize) -> bool) {
        const RETRY: Duration = Duration::from_secs(1);
        if self.missing.is_some_and(|t| t.elapsed() < RETRY) || !pad::in_front() {
            return ctx.request_repaint_after(RETRY / 4);
        }
        let held = pad::held();
        self.missing = held.is_none().then(Instant::now);
        ctx.request_repaint_after(Duration::from_millis(16));
        self.press(held.unwrap_or(0), accepts);
    }

    fn press(&mut self, held: u32, accepts: impl Fn(usize) -> bool) {
        let new = held & !self.held.replace(held).unwrap_or(u32::MAX);
        let mut pressed = (0..u32::BITS as usize).filter(|i| new >> i & 1 == 1);
        if let Some(input) = pressed.find(|i| accepts(*i)) {
            self.selected = Some(input);
        }
    }

    pub fn connected(&self) -> bool {
        self.missing.is_none()
    }

    /// Touche du clavier tapée pour le bouton choisi. Les clics servent à choisir dans la fenêtre.
    pub fn typed(&mut self) -> Captured {
        if self.selected.is_none() || !pad::in_front() {
            self.capture = None;
            return Captured::Waiting;
        }
        let mut keys = mapping::pressed_keys();
        keys.retain(|vk| mapping::is_keyboard(*vk));
        let capture = self.capture.get_or_insert_with(|| Capture::new(0));
        capture.step(&keys)
    }
}

/// Dessine la manette et ses cases. `values` : texte de chaque case, `None` si elle ne se règle
/// pas. Rend la case cliquée.
pub fn show(
    ui: &mut Ui,
    theme: &Theme,
    state: &State,
    values: &[Option<String>; 13],
) -> Option<usize> {
    let scale = (ui.available_width() / SIZE.x).min(1.0);
    let (area, _) = ui.allocate_exact_size(SIZE * scale, Sense::hover());
    let at = |v: Vec2| area.min + v * scale;
    let on_pad = |v: Vec2| at(CENTER + v);
    let held = state.held.unwrap_or(0);

    let responses: Vec<(Response, Rect)> = SPOTS
        .iter()
        .enumerate()
        .map(|(i, spot)| {
            let sense = match values[i] {
                Some(_) => Sense::click(),
                None => Sense::hover(),
            };
            let card = Rect::from_min_size(at(spot.card), CARD * scale);
            let id = ui.scope_id().with(("manette", spot.name));
            let shape = Rect::from_points(&spot.form.points().map(on_pad));
            let shape = shape.expand(spot.form.half() * scale);
            let on_shape = ui.interact(shape, id.with("dessin"), sense);
            let on_card = ui.interact(card, id, sense);
            let value = values[i].as_deref().unwrap_or("non réglable");
            let label = format!("{} : {value}", spot.name);
            on_card.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, values[i].is_some(), &label)
            });
            (on_card | on_shape, card)
        })
        .collect();

    let selected = state.selected.map(|i| spot_of(i).name);
    // Choisi ou enfoncé, puis survolé.
    let on = |i: usize| {
        let pressed = SPOTS[i].inputs.iter().any(|input| held >> input & 1 == 1);
        pressed || selected == Some(SPOTS[i].name)
    };
    let hovered = |i: usize| responses[i].0.hovered() && values[i].is_some();
    let painter = ui.painter().clone();
    let mix = |share| theme.panel.lerp_to_gamma(theme.text, share);

    shell(&painter, [mix(0.27), mix(0.12)], mix(0.42), scale, on_pad);
    for (i, spot) in SPOTS.iter().enumerate() {
        let normal = match spot.form {
            Form::Band(..) => mix(0.24),
            _ => theme.panel.lerp_to_gamma(Color32::BLACK, 0.35),
        };
        let color = match () {
            _ if on(i) => theme.accent,
            _ if hovered(i) => normal.lerp_to_gamma(theme.accent, 0.4),
            _ => normal,
        };
        let ink = if on(i) { theme.on_accent() } else { theme.text };
        let halo = theme.accent.gamma_multiply(0.3);
        let rim = Stroke::new(1.5 * scale, if on(i) { halo } else { mix(0.4) });
        match spot.form {
            Form::Band(half, ..) => {
                let points = spot.form.points().map(on_pad);
                if on(i) {
                    band(&painter, &points, (half + 4.0) * scale, halo.to_opaque());
                }
                band(&painter, &points, half * scale, color);
                let middle = points[points.len() / 2];
                painter.text(
                    middle,
                    Align2::CENTER_CENTER,
                    spot.name,
                    bold(12.0 * scale),
                    ink,
                );
            }
            Form::Stick(center) => {
                let (center, half) = (on_pad(center), spot.form.half() * scale);
                if on(i) {
                    painter.circle_filled(center, half + 5.0 * scale, halo);
                }
                painter.circle(
                    center,
                    half,
                    theme.panel.lerp_to_gamma(Color32::BLACK, 0.5),
                    rim,
                );
                let cap = if on(i) || hovered(i) { color } else { mix(0.2) };
                painter.circle(center, half * 0.7, cap, rim);
                painter.circle_stroke(
                    center,
                    half * 0.48,
                    Stroke::new(scale, ink.gamma_multiply(0.25)),
                );
            }
            Form::Cross(center) => {
                let (center, half) = (on_pad(center), spot.form.half() * scale);
                painter.circle(
                    center,
                    half,
                    theme.panel.lerp_to_gamma(Color32::BLACK, 0.5),
                    rim,
                );
                let arm = half * 0.76;
                let cap = if on(i) || hovered(i) {
                    color
                } else {
                    mix(0.24)
                };
                for size in [vec2(arm * 2.0, arm * 0.68), vec2(arm * 0.68, arm * 2.0)] {
                    painter.rect_filled(Rect::from_center_size(center, size), 4.0 * scale, cap);
                }
                for way in [Vec2::UP, Vec2::DOWN, Vec2::LEFT, Vec2::RIGHT] {
                    let tip = center + way * arm * 0.82;
                    let base = center + way * arm * 0.56;
                    let side = way.rot90() * arm * 0.17;
                    let points = vec![tip, base + side, base - side];
                    let ink = ink.gamma_multiply(0.6);
                    painter.add(Shape::convex_polygon(points, ink, Stroke::NONE));
                }
            }
            Form::Button(center) => {
                let (center, half) = (on_pad(center), spot.form.half() * scale);
                if on(i) {
                    painter.circle_filled(center, half + 5.0 * scale, halo);
                }
                painter.circle(center, half, color, rim);
                let ink = if on(i) { ink } else { tint(theme, spot) };
                painter.text(
                    center,
                    Align2::CENTER_CENTER,
                    spot.name,
                    bold(16.0 * scale),
                    ink,
                );
            }
            Form::Small(center) => {
                let (center, half) = (on_pad(center), spot.form.half() * scale);
                if on(i) {
                    painter.circle_filled(center, half + 4.0 * scale, halo);
                }
                painter.circle(center, half, color, rim);
                let pen = Stroke::new(1.3 * scale, ink);
                if spot.name == "Start" {
                    for y in [-3.5, 0.0, 3.5] {
                        let y = center.y + y * scale;
                        painter.hline(center.x - 4.5 * scale..=center.x + 4.5 * scale, y, pen);
                    }
                } else {
                    for shift in [-1.5, 1.5] {
                        let center = center + Vec2::splat(shift * scale);
                        let square = Rect::from_center_size(center, Vec2::splat(6.5 * scale));
                        painter.rect(square, 1.0, color, pen, StrokeKind::Middle);
                    }
                }
            }
        }
    }

    for (i, spot) in SPOTS.iter().enumerate() {
        let (response, card) = &responses[i];
        let set = values[i].as_deref().is_some_and(|text| !text.is_empty());
        let border = match () {
            _ if on(i) => theme.accent,
            _ if hovered(i) => theme.accent.gamma_multiply(0.6),
            _ => theme.border(),
        };
        let fill = match () {
            _ if on(i) => theme.card.lerp_to_gamma(theme.accent, 0.22),
            _ if set || hovered(i) => theme.card,
            _ => theme.card.gamma_multiply(0.45),
        };
        let corner = CornerRadius::same(theme.rounding);
        painter.rect(
            *card,
            corner,
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        let inside = card.shrink2(vec2(14.0, 0.0) * scale);
        let name = painter.text(
            inside.left_center(),
            Align2::LEFT_CENTER,
            spot.name,
            bold(13.0 * scale),
            tint(theme, spot),
        );
        let (text, color) = match values[i].as_deref() {
            None => ("Non réglable", theme.weak().gamma_multiply(0.6)),
            Some("") => ("+", theme.weak()),
            Some(text) => (text, theme.text),
        };
        let font = bold(14.0 * scale);
        let galley =
            egui::WidgetText::from(egui::RichText::new(text).font(font.clone()).color(color));
        let room = inside.max.x - name.max.x - 10.0 * scale;
        let galley = galley.into_galley(ui, Some(egui::TextWrapMode::Truncate), room, font);
        if galley.elided {
            response.clone().on_hover_text(text);
        }
        let corner = inside.right_center() - vec2(galley.size().x, galley.size().y / 2.0);
        painter.galley(corner, galley, color);
    }
    responses
        .iter()
        .position(|(response, _)| response.clicked())
}

fn bold(size: f32) -> FontId {
    FontId::new(size, theme::bold_family())
}

/// Couleurs des quatre boutons d'une manette Xbox.
fn tint(theme: &Theme, spot: &Spot) -> Color32 {
    let [r, g, b] = match spot.name {
        "A" => [0x6c, 0xc9, 0x6f],
        "B" => [0xf2, 0x6d, 0x6d],
        "X" => [0x5c, 0xa8, 0xf5],
        "Y" => [0xf0, 0xc0, 0x4e],
        _ => return theme.text.gamma_multiply(0.75),
    };
    Color32::from_rgb(r, g, b)
}

/// Bande aux bouts ronds.
fn band(painter: &egui::Painter, points: &[Pos2], half: f32, color: Color32) {
    painter.add(Shape::line(points.to_vec(), Stroke::new(half * 2.0, color)));
    for end in [points[0], points[points.len() - 1]] {
        painter.circle_filled(end, half, color);
    }
}

/// Contour de la moitié gauche, en courbes de Bézier : du bord vers le milieu.
#[rustfmt::skip]
const TOP: [[(f32, f32); 4]; 3] = [
    [(-212.0, 100.0), (-210.0, 28.0), (-190.0, -62.0), (-152.0, -84.0)],
    [(-152.0, -84.0), (-130.0, -97.0), (-104.0, -98.0), (-78.0, -92.0)],
    [(-78.0, -92.0), (-52.0, -86.0), (-24.0, -86.0), (0.0, -86.0)],
];
#[rustfmt::skip]
const BOTTOM: [[(f32, f32); 4]; 3] = [
    [(-212.0, 100.0), (-212.0, 144.0), (-196.0, 170.0), (-170.0, 168.0)],
    [(-170.0, 168.0), (-134.0, 164.0), (-130.0, 98.0), (-88.0, 88.0)],
    [(-88.0, 88.0), (-58.0, 82.0), (-24.0, 82.0), (0.0, 82.0)],
];

fn curve(parts: &[[(f32, f32); 4]]) -> Vec<Vec2> {
    let mut points = Vec::new();
    for part in parts {
        for i in 0..=16 {
            let t = i as f32 / 16.0;
            let u = 1.0 - t;
            let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            let sum = part.iter().zip(weights);
            points.push(sum.fold(Vec2::ZERO, |sum, (p, w)| sum + vec2(p.0, p.1) * w));
        }
    }
    points
}

/// Hauteur de la courbe à cette abscisse. Les courbes avancent toujours vers la droite.
fn height(curve: &[Vec2], x: f32) -> f32 {
    let after = curve.partition_point(|p| p.x < x).clamp(1, curve.len() - 1);
    let (a, b) = (curve[after - 1], curve[after]);
    let share = (x - a.x) / (b.x - a.x).max(0.001);
    a.y + (b.y - a.y) * share.clamp(0.0, 1.0)
}

/// La coque est creuse entre les poignées : elle est remplie bande par bande, avec un dégradé du
/// haut vers le bas.
fn shell(
    painter: &egui::Painter,
    colors: [Color32; 2],
    rim: Color32,
    scale: f32,
    on_pad: impl Fn(Vec2) -> Pos2,
) {
    let (top, bottom) = (curve(&TOP), curve(&BOTTOM));
    let edge = -top[0].x as i32;
    let color = |y: f32| colors[0].lerp_to_gamma(colors[1], ((y + 98.0) / 266.0).clamp(0.0, 1.0));
    let mut mesh = Mesh::default();
    for step in -edge..=edge {
        let x = step as f32;
        for y in [&top, &bottom].map(|curve| height(curve, -x.abs())) {
            mesh.colored_vertex(on_pad(vec2(x, y)), color(y));
        }
        if step > -edge {
            let i = mesh.vertices.len() as u32;
            mesh.add_triangle(i - 4, i - 3, i - 2);
            mesh.add_triangle(i - 3, i - 2, i - 1);
        }
    }
    painter.add(Shape::mesh(mesh));
    // Le trait adoucit les bords, crénelés sinon.
    let mirror = |p: &Vec2| vec2(-p.x, p.y);
    let outline = bottom.iter().rev().copied().chain(top.iter().copied());
    let outline = outline.chain(top.iter().rev().map(mirror));
    let outline = outline.chain(bottom.iter().map(mirror));
    let points = outline.map(on_pad).collect();
    painter.add(Shape::closed_line(points, Stroke::new(2.0 * scale, rim)));
}

/// Nom d'une entrée, avec le sens pour un stick ou la croix.
pub fn title(input: usize) -> String {
    match way(input) {
        "" => mapping::name(Input::Pad(input)),
        way => format!("{} : {}", spot_of(input).name, way.to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rien ne se touche : ni deux boutons, ni une bande et la coque.
    #[test]
    fn buttons_are_apart() {
        for (i, a) in SPOTS.iter().enumerate() {
            for b in &SPOTS[i + 1..] {
                let (pa, pb) = (a.form.points(), b.form.points());
                let pairs = pa
                    .iter()
                    .flat_map(|a| pb.iter().map(move |b| (*a - *b).length()));
                let gap = pairs.fold(f32::MAX, f32::min) - a.form.half() - b.form.half();
                assert!(gap >= 6.0, "{} et {} : {gap}", a.name, b.name);
            }
            let (top, bottom) = (curve(&TOP), curve(&BOTTOM));
            for p in a.form.points() {
                let near = top
                    .iter()
                    .chain(&bottom)
                    .map(|q| (vec2(-p.x.abs(), p.y) - *q).length());
                let gap = near.fold(f32::MAX, f32::min) - a.form.half();
                assert!(gap >= 5.0, "{} et la coque : {gap}", a.name);
            }
        }
    }

    #[test]
    fn every_input_has_one_spot() {
        for input in 0..24 {
            let spots = SPOTS.iter().filter(|s| s.inputs.contains(&input));
            assert_eq!(spots.count(), 1, "{input}");
        }
        assert_eq!(title(2), "X");
        assert_eq!(title(18), "Stick gauche : gauche");
        assert_eq!(title(7), "Stick droit : clic");
    }

    #[test]
    fn a_new_press_selects() {
        let mut state = State::default();
        // Déjà enfoncé à l'ouverture : ignoré.
        state.press(1, |_| true);
        assert_eq!(state.selected, None);
        state.press(0, |_| true);
        state.press(1 << 2, |_| true);
        assert_eq!(state.selected, Some(2));
        // Une entrée qui ne se règle pas ne change rien.
        state.press(1 << 2 | 1 << 20, |i| i < 16);
        assert_eq!(state.selected, Some(2));
    }

    #[test]
    fn outline_moves_right() {
        for parts in [TOP, BOTTOM] {
            let curve = curve(&parts);
            assert!(curve.windows(2).all(|p| p[1].x >= p[0].x - 0.01));
        }
    }
}

//! Page « Téléchargements », sur le modèle de celle du launcher Epic.

use crate::library::{self, Game};
use crate::{App, Page, RowIcon, covers, crop, epic};
use eframe::egui::{
    self, Align2, Color32, FontId, Painter, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui,
    pos2, vec2,
};

const CARD_HEIGHT: f32 = 196.0;
const HEAD_HEIGHT: f32 = 90.0;
const RECENT_HEIGHT: f32 = 90.0;
const CURVES: [&str; 3] = ["Téléchargement", "Lecture", "Écriture"];

#[derive(Clone, Copy)]
enum Mark {
    Pause,
    Resume,
    Cancel,
}

impl App {
    pub fn transfers(&self) -> impl Iterator<Item = &epic::Job> {
        let jobs = self.job.iter().chain(&self.paused);
        jobs.filter(|j| j.is_download())
    }

    /// Part téléchargée d'un jeu en cours d'installation ou en pause.
    pub fn share(&self, id: &str) -> Option<f32> {
        let job = self.transfers().find(|j| j.id == id)?;
        Some(job.progress.as_ref().map_or(0.0, epic::Progress::share))
    }

    pub fn downloads_row(&mut self, ui: &mut Ui) {
        let share = self.transfers().next().map(|j| (j.id.clone(), j.paused));
        let (share, meta) = match share {
            None => (0.0, String::new()),
            Some((id, paused)) => {
                let share = self.share(&id).unwrap_or(0.0);
                let percent = percent(share);
                (share, if paused { "En pause".into() } else { percent })
            }
        };
        let active = self.page == Page::Downloads;
        let icon = RowIcon::Ring(share);
        if self
            .row(ui, active, icon, "Téléchargements", &meta)
            .clicked()
        {
            self.page = Page::Downloads;
        }
    }

    pub fn downloads_page(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Téléchargements").font(self.bold(1.7)));
        let active: Vec<String> = self.transfers().map(|j| j.id.clone()).collect();
        if active.is_empty() && self.finished.is_empty() {
            ui.add_space(12.0);
            ui.label("Aucun téléchargement. Les jeux que tu installes apparaissent ici.");
        }
        if !active.is_empty() {
            self.section(ui, "EN COURS");
        }
        for id in active {
            self.download_card(ui, &id);
        }
        if !self.finished.is_empty() {
            self.section(ui, "RÉCENTS");
        }
        for (id, at) in self.finished.clone() {
            let Some(game) = self.game_mut(&id).cloned() else {
                continue;
            };
            let size = vec2(ui.available_width(), RECENT_HEIGHT);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            self.card_head(ui, rect, &game, response.hovered());
            let line = rect.min + vec2(74.0, 56.0);
            let text = format!("Terminé {}", ago(library::now().saturating_sub(at)));
            let small = FontId::proportional(self.theme.font_size * 0.9);
            ui.painter()
                .text(line, Align2::LEFT_CENTER, text, small, self.theme.weak());
            if response.clicked() {
                self.page = Page::Game(id);
            }
        }
    }

    /// Fond, jaquette et nom.
    fn card_head(&mut self, ui: &Ui, rect: Rect, game: &Game, lit: bool) {
        let border = match lit {
            true => self.theme.accent,
            false => self.theme.border(),
        };
        let stroke = Stroke::new(1.0, border);
        let radius = self.theme.rounding;
        ui.painter()
            .rect(rect, radius, self.theme.card, stroke, StrokeKind::Inside);
        let cover = Rect::from_min_size(rect.min + vec2(14.0, 13.0), vec2(43.0, 64.0));
        self.paint_cover(ui, cover, game);
        let name = RichText::new(game.name()).font(self.bold(1.15));
        let at = rect.min + vec2(74.0, 28.0);
        self.text_line(ui, at, rect.width() - 190.0, name);
    }

    pub fn download_card(&mut self, ui: &mut Ui, id: &str) {
        let Some(game) = self.game_mut(id).cloned() else {
            return;
        };
        let Some(job) = self.transfers().find(|j| j.id == id) else {
            return;
        };
        let mut progress = job.progress.clone().unwrap_or_default();
        let (paused, task) = (job.paused, job.task.clone());
        let state = match (paused, job.state.as_str(), &progress.left) {
            (true, ..) => "En pause".into(),
            (_, "", Some(left)) => format!("{}  ·  {left}", job.verb()),
            (_, "", None) => job.verb().into(),
            (_, state, _) => state.to_owned(),
        };
        // En pause, `job` n'est plus celui qui tourne.
        let running = self.job.as_ref().is_some_and(|j| j.id == id);
        // Un relevé par seconde : l'affichage glisse de l'un à l'autre.
        let smooth = |name: (&str, usize), value: f32| {
            let id = egui::Id::unique((id, name));
            ui.ctx().animate_value_with_time(id, value, 1.0)
        };
        progress.done = smooth(("done", 0), progress.done as f32).into();
        let count = progress.count as f32;
        let late = (count - smooth(("count", 0), count)).clamp(0.0, 1.0);
        let speeds: [(f32, f32); 3] = std::array::from_fn(|i| {
            let speeds = &progress.speeds[i];
            let last = speeds.last().copied().filter(|_| running);
            let top = speeds.iter().copied().fold(0.0, f32::max);
            (
                smooth(("speed", i), last.unwrap_or(0.0)),
                smooth(("top", i), top),
            )
        });

        let size = vec2(ui.available_width(), CARD_HEIGHT);
        let (rect, card) = ui.allocate_exact_size(size, Sense::hover());
        self.card_head(ui, rect, &game, false);
        let theme = &self.theme;
        let (weak, accent) = (theme.weak(), theme.accent);
        let small = FontId::proportional(theme.font_size * 0.9);
        let painter = ui.painter();

        let bar = Rect::from_min_max(
            rect.min + vec2(74.0, 45.0),
            pos2(rect.right() - 104.0, rect.top() + 49.0),
        );
        painter.rect_filled(bar, 2, theme.border());
        let mut full = bar;
        full.set_width(bar.width() * progress.share());
        painter.rect_filled(full, 2, if paused { weak } else { accent });
        let under = bar.bottom() + 14.0;
        let at = pos2(bar.left(), under);
        painter.text(at, Align2::LEFT_CENTER, state, small.clone(), theme.text);
        if progress.total > 0.0 {
            let text = format!(
                "{} sur {}",
                size_text(progress.done),
                size_text(progress.total)
            );
            let at = pos2(bar.right(), under);
            painter.text(at, Align2::RIGHT_CENTER, text, small.clone(), weak);
        }

        let line = Stroke::new(1.0, theme.border());
        let split = rect.top() + HEAD_HEIGHT;
        painter.hline(rect.x_range(), split, line);
        let width = rect.width() / 3.0;
        // Seconde montrée par la souris, comptée depuis la droite : la même sur les trois courbes.
        let mouse = card.hover_pos().filter(|p| p.y > split);
        let age = mouse.map(|p| {
            let part = ((p.x - rect.left()) / width).fract();
            (1.0 - part) * (epic::HISTORY - 2) as f32
        });
        for (i, name) in CURVES.iter().enumerate() {
            let left = rect.left() + width * i as f32;
            let column = Rect::from_min_max(pos2(left, split), pos2(left + width, rect.bottom()));
            if i > 0 {
                painter.vline(left, column.y_range(), line);
            }
            let (speed, top) = speeds[i];
            let graph = column.shrink2(vec2(1.0, 1.0));
            paint_curve(
                &painter.with_clip_rect(graph.intersect(painter.clip_rect())),
                Rect::from_min_max(graph.min + vec2(0.0, 48.0), graph.max),
                &progress.speeds[i],
                late,
                top,
                if paused { weak } else { accent },
                age,
            );
            let at = column.min + vec2(16.0, 18.0);
            painter.text(at, Align2::LEFT_CENTER, name, self.bold(0.9), theme.text);
            let at = column.min + vec2(16.0, 38.0);
            let text = speed_text(speed);
            painter.text(at, Align2::LEFT_CENTER, text, small.clone(), weak);
        }
        if let (Some(mouse), Some(age)) = (mouse, age)
            && let [Some(down), Some(read), Some(write)] =
                progress.speeds.each_ref().map(|s| speed_at(s, age + late))
        {
            let when = match age.round() {
                0.0 if paused => "À la pause".into(),
                0.0 => "Maintenant".into(),
                age if paused => format!("{age} s avant la pause"),
                age => format!("Il y a {age} s"),
            };
            // Sous la carte, pour ne cacher aucune courbe.
            let at = pos2(mouse.x, rect.bottom());
            let (ctx, layer) = (ui.ctx().clone(), ui.layer_id());
            egui::Tooltip::always_open(ctx, layer, card.id, at).show(|ui| {
                egui::Grid::new("speeds").show(ui, |ui| {
                    ui.strong(when);
                    ui.weak("Débit");
                    ui.weak("Pic");
                    ui.end_row();
                    for (i, speed) in [down, read, write].into_iter().enumerate() {
                        let top = progress.speeds[i].iter().copied().fold(0.0, f32::max);
                        ui.label(CURVES[i]);
                        ui.strong(speed_text(speed));
                        ui.label(speed_text(top));
                        ui.end_row();
                    }
                });
            });
        }

        let slot = |i: f32| {
            let min = pos2(
                rect.right() - 14.0 - 34.0 * i - 6.0 * (i - 1.0),
                rect.top() + 28.0,
            );
            Rect::from_min_size(min, vec2(34.0, 34.0))
        };
        let cancel = self.mark_button(ui, slot(1.0), Mark::Cancel, "Arrêter", "Arrêter");
        let (mark, label) = match paused {
            true => (Mark::Resume, "Reprendre"),
            false => (Mark::Pause, "Pause"),
        };
        let toggle = self.mark_button(ui, slot(2.0), mark, label, label);
        if cancel && matches!(task, epic::Task::Install(_)) {
            self.stopping = Some(id.into());
        } else if cancel && !running {
            self.paused.retain(|p| p.id != id);
        } else if toggle && !running {
            self.start_job(ui.ctx(), id, task);
        } else if (cancel || toggle)
            && let Some(job) = &mut self.job
        {
            job.paused = toggle;
            job.stop();
        }
    }

    fn mark_button(&self, ui: &mut Ui, rect: Rect, mark: Mark, label: &str, hint: &str) -> bool {
        // `ui.put` déplacerait la suite de la page.
        let button = ui
            .new_child(egui::UiBuilder::new().max_rect(rect))
            .add_sized(rect.size(), egui::Button::new(""));
        button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        let color = self.theme.text;
        let (painter, c) = (ui.painter(), rect.center());
        match mark {
            Mark::Pause => {
                for x in [-3.5, 3.5] {
                    let part = Rect::from_center_size(c + vec2(x, 0.0), vec2(2.5, 13.0));
                    painter.rect_filled(part, 1, color);
                }
            }
            Mark::Resume => {
                let points = [vec2(-4.0, -6.5), vec2(7.0, 0.0), vec2(-4.0, 6.5)].map(|v| c + v);
                painter.add(Shape::convex_polygon(points.into(), color, Stroke::NONE));
            }
            Mark::Cancel => {
                for y in [-5.5, 5.5] {
                    let ends = [c - vec2(5.5, y), c + vec2(5.5, y)];
                    painter.line_segment(ends, Stroke::new(1.8, color));
                }
            }
        }
        button.on_hover_text(hint).clicked()
    }

    /// Jaquette grise qui reprend ses couleurs de gauche à droite.
    pub fn paint_installing(&mut self, ui: &mut Ui, cover: Rect, game: &Game, share: f32) {
        let path = game.cover().map(Into::into);
        let grey =
            path.and_then(|p: std::path::PathBuf| self.covers.get(ui.ctx(), &p, covers::GREY));
        match grey {
            Some(grey) => egui::Image::new(&grey)
                .uv(crop(grey.resolution_vec2(), cover.size()))
                .tint(Color32::from_gray(150))
                .corner_radius(self.theme.rounding)
                .paint_at(ui, cover),
            None => {
                self.paint_cover(ui, cover, game);
                let (radius, shade) = (self.theme.rounding, Color32::from_black_alpha(150));
                ui.painter().rect_filled(cover, radius, shade);
            }
        }
        let mut done = cover;
        done.set_width(cover.width() * share);
        let mut part = ui.new_child(egui::UiBuilder::new().max_rect(cover));
        part.set_clip_rect(done.intersect(ui.clip_rect()));
        self.paint_cover(&part, cover, game);
    }
}

/// Débits de la dernière minute, le plus récent à droite. `late` : part du dernier relevé encore
/// hors du cadre. `top` : débit en haut du cadre. `age` : seconde à marquer.
fn paint_curve(
    painter: &Painter,
    rect: Rect,
    speeds: &[f32],
    late: f32,
    top: f32,
    color: Color32,
    age: Option<f32>,
) {
    if speeds.len() < 2 || top <= 0.0 {
        return;
    }
    let step = rect.width() / (epic::HISTORY - 2) as f32;
    let place = |age: f32, speed: f32| {
        let y = rect.bottom() - rect.height() * 0.92 * speed / top;
        pos2(rect.right() - step * age, y)
    };
    let point = |(i, speed): (usize, &f32)| place((speeds.len() - 1 - i) as f32 - late, *speed);
    let points: Vec<_> = speeds.iter().enumerate().map(point).collect();
    let mut area = egui::Mesh::default();
    // Teinte selon la hauteur seule : sinon chaque segment fait une bande.
    for (i, p) in points.iter().enumerate() {
        let height = (rect.bottom() - p.y) / rect.height();
        area.colored_vertex(*p, color.gamma_multiply(0.04 + 0.36 * height));
        area.colored_vertex(pos2(p.x, rect.bottom()), color.gamma_multiply(0.04));
        if i > 0 {
            let n = 2 * i as u32;
            area.add_triangle(n - 2, n - 1, n);
            area.add_triangle(n - 1, n, n + 1);
        }
    }
    painter.add(area);
    painter.add(Shape::line(points, Stroke::new(1.5, color)));
    if let Some(age) = age
        && let Some(speed) = speed_at(speeds, age + late)
    {
        let mark = place(age, speed);
        let line = Stroke::new(1.0, color.gamma_multiply(0.6));
        painter.vline(mark.x, rect.y_range(), line);
        painter.circle_filled(mark, 3.5, color);
    }
}

/// Débit `age` secondes avant le dernier relevé, lu sur la courbe. Rien avant le premier relevé.
fn speed_at(speeds: &[f32], age: f32) -> Option<f32> {
    let at = speeds.len().checked_sub(1)? as f32 - age;
    let before = *speeds.get((at >= 0.0).then_some(at as usize)?)?;
    let after = speeds.get(at as usize + 1).unwrap_or(&before);
    Some(before + (after - before) * at.fract())
}

fn speed_text(speed: f32) -> String {
    format!("{speed:.1} Mo/s").replace('.', ",")
}

/// Anneau de progression autour d'une flèche vers le bas.
pub fn paint_ring(painter: &Painter, center: egui::Pos2, share: f32, rest: Color32, done: Color32) {
    painter.circle_stroke(center, 10.5, Stroke::new(1.5, rest));
    let angle = |i: u8| std::f32::consts::TAU * share * f32::from(i) / 48.0;
    let arc = (0..=48).map(|i| center + 10.5 * vec2(angle(i).sin(), -angle(i).cos()));
    if share > 0.0 {
        painter.add(Shape::line(arc.collect(), Stroke::new(2.0, done)));
    }
    let stroke = Stroke::new(1.5, rest);
    let line = |a, b| painter.line_segment([center + a, center + b], stroke);
    line(vec2(0.0, -5.0), vec2(0.0, 2.0));
    line(vec2(-3.0, -1.0), vec2(0.0, 2.0));
    line(vec2(3.0, -1.0), vec2(0.0, 2.0));
    line(vec2(-4.0, 5.0), vec2(4.0, 5.0));
}

/// Arrondi vers le bas : 100 % veut dire fini.
pub fn percent(share: f32) -> String {
    format!("{} %", (share * 100.0) as u32)
}

/// Taille donnée en Mio, écrite comme dans Windows.
pub fn size_text(mib: f64) -> String {
    match mib {
        ..1024.0 => format!("{mib:.0} Mo"),
        _ => format!("{:.2} Go", mib / 1024.0).replace('.', ","),
    }
}

fn ago(seconds: u64) -> String {
    match seconds / 60 {
        0 => "à l'instant".into(),
        m @ 1..60 => format!("il y a {m} min"),
        m => format!("il y a {} h", m / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        assert_eq!(size_text(512.4), "512 Mo");
        assert_eq!(size_text(6717.44), "6,56 Go");
        assert_eq!(percent(0.999), "99 %");
        assert_eq!(ago(59), "à l'instant");
        assert_eq!(ago(7300), "il y a 2 h");
        assert_eq!(speed_text(43.25), "43,2 Mo/s");
    }

    #[test]
    fn reads_speed_on_curve() {
        let speeds = [10.0, 20.0, 40.0];
        assert_eq!(speed_at(&speeds, 0.0), Some(40.0));
        assert_eq!(speed_at(&speeds, 0.5), Some(30.0));
        assert_eq!(speed_at(&speeds, 2.0), Some(10.0));
        assert_eq!(speed_at(&speeds, 2.1), None);
        assert_eq!(speed_at(&[], 0.0), None);
    }
}

//! Page « On joue à quoi ? » : les affiches défilent et s'arrêtent sur un jeu.

use crate::library::{self, Game, Library};
use crate::{App, COVER_PIXELS, Focus, Page, noel};
use eframe::egui::{self, Color32, Rect, RichText, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use std::hash::{BuildHasher, Hasher, RandomState};

/// Affiches passées avant l'arrêt.
const TURNS: usize = 30;
/// Affiches visibles de chaque côté.
const SIDE: usize = 4;
const SPIN: f64 = 3.4;
const FORGOTTEN: u64 = 60 * 86_400;

#[derive(Clone, Copy, PartialEq)]
pub enum Pool {
    Installed,
    Never,
    Forgotten,
}

pub struct Roulette {
    pool: Pool,
    /// Identifiants des jeux, dans l'ordre du défilé. Vide : aucun jeu ne convient.
    reel: Vec<String>,
    /// Heure de départ. `None` : part à la prochaine image.
    start: Option<f64>,
    /// L'arrêt a déjà donné la sélection au bouton.
    landed: bool,
}

/// `now` : heure Unix.
fn fits(game: &Game, pool: Pool, now: u64) -> bool {
    match pool {
        Pool::Installed => game.installed,
        Pool::Never => game.last_played.is_none() && game.playtime().unwrap_or(0) == 0,
        Pool::Forgotten => game
            .last_played
            .is_some_and(|at| now.saturating_sub(at) > FORGOTTEN),
    }
}

fn random(below: usize) -> usize {
    // Chaque `RandomState` a sa propre clé, tirée au hasard.
    (RandomState::new().build_hasher().finish() % below as u64) as usize
}

/// Mélange `ids`, puis les répète sur toute la longueur du défilé. `last` ne ressort pas.
fn reel(mut ids: Vec<String>, last: Option<&str>) -> Vec<String> {
    let count = ids.len();
    if count == 0 {
        return ids;
    }
    for i in (1..count).rev() {
        ids.swap(i, random(i + 1));
    }
    let chosen = (SIDE + TURNS) % count;
    if count > 1 && Some(ids[chosen].as_str()) == last {
        ids.swap(chosen, (chosen + 1 + random(count - 1)) % count);
    }
    let length = 2 * SIDE + TURNS + 1;
    ids.into_iter().cycle().take(length).collect()
}

impl Roulette {
    pub fn new(library: &Library, pool: Pool, last: Option<&str>) -> Self {
        let now = library::now();
        let games = library.games.iter();
        let games = games.filter(|g| library.shown(g) && fits(g, pool, now));
        Self {
            pool,
            reel: reel(games.map(|g| g.found.id.clone()).collect(), last),
            start: None,
            landed: false,
        }
    }

    fn chosen(&self) -> Option<&str> {
        self.reel.get(SIDE + TURNS).map(String::as_str)
    }
}

/// Part vite, puis ralentit jusqu'à l'arrêt.
fn position(share: f64) -> f32 {
    let left = 1.0 - share.clamp(0.0, 1.0);
    SIDE as f32 + TURNS as f32 * (1.0 - left.powi(4)) as f32
}

impl App {
    pub fn roulette_page(&mut self, ui: &mut Ui) {
        let Some(mut roulette) = self.roulette.take() else {
            self.page = Page::Library;
            return;
        };
        let mut again = None;
        ui.label(RichText::new("On joue à quoi ?").font(self.bold(1.7)));
        ui.horizontal(|ui| {
            for (pool, label) in [
                (Pool::Installed, "Installés"),
                (Pool::Never, "Jamais lancés"),
                (Pool::Forgotten, "Oubliés depuis 2 mois"),
            ] {
                let chosen = roulette.pool == pool;
                if ui.selectable_label(chosen, label).clicked() && !chosen {
                    again = Some(pool);
                }
            }
        });
        if roulette.reel.is_empty() {
            ui.centered_and_justified(|ui| ui.label("Aucun jeu ici."));
        } else {
            let time = ui.input(|i| i.time);
            let start = *roulette.start.get_or_insert(time);
            let share = match noel::animations_enabled() {
                true => (time - start) / SPIN,
                false => 1.0,
            };
            let stopped = share >= 1.0;
            if !stopped {
                ui.ctx().request_repaint();
            }
            let foot = 128.0;
            let height = (ui.available_height() - foot).clamp(160.0, 460.0);
            let slack = (ui.available_height() - foot - height).max(0.0) / 2.0;
            ui.add_space(slack);
            let size = vec2(ui.available_width(), height);
            let (area, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            self.paint_reel(ui, area, &roulette.reel, position(share), stopped);
            let id = roulette.chosen().unwrap_or_default().to_owned();
            let game = self.game_mut(&id).cloned();
            if let Some(game) = game.filter(|_| stopped)
                && self.offer(ui, &game, &mut roulette.landed)
            {
                again = Some(roulette.pool);
            }
        }
        if let Some(pool) = again {
            let last = roulette.chosen();
            roulette = Roulette::new(&self.library, pool, last);
            ui.ctx().request_repaint();
        }
        self.roulette = Some(roulette);
    }

    /// Nom du jeu tiré et ses deux boutons. Vrai : relancer.
    fn offer(&mut self, ui: &mut Ui, game: &Game, landed: &mut bool) -> bool {
        let detail = match (game.last_played, game.playtime()) {
            (None, None | Some(0)) => "Jamais lancé".into(),
            (None, Some(minutes)) => format!("{} de jeu", crate::duration(minutes)),
            (Some(at), minutes) => {
                let days = library::now().saturating_sub(at) / 86_400;
                let ago = match days {
                    0 => "Joué il y a moins de 24 h".into(),
                    1 => "Joué hier".into(),
                    2..60 => format!("Joué il y a {days} jours"),
                    _ => format!("Joué il y a {} mois", days / 30),
                };
                match minutes.filter(|m| *m > 0) {
                    Some(minutes) => format!("{ago}  ·  {} de jeu", crate::duration(minutes)),
                    None => ago,
                }
            }
        };
        ui.vertical_centered(|ui| {
            let name = RichText::new(game.name()).font(self.bold(1.6));
            ui.add(egui::Label::new(name).truncate());
            ui.colored_label(self.theme.weak(), detail);
        });
        ui.add_space(4.0);
        let (row, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 40.0), egui::Sense::hover());
        let (left, right) = (150.0, 110.0);
        let start = pos2(row.center().x - (left + right + 8.0) / 2.0, row.top());
        let mut put = |x: f32, width: f32, button: egui::Button<'static>| {
            let rect = Rect::from_min_size(start + vec2(x, 0.0), vec2(width, 38.0));
            ui.new_child(UiBuilder::new().max_rect(rect))
                .add_sized(rect.size(), button)
        };
        let label = if game.installed {
            "Jouer"
        } else {
            "Voir le jeu"
        };
        let main = put(0.0, left, self.accent_button(label));
        let again = put(left + 8.0, right, egui::Button::new("Relancer"));
        if !std::mem::replace(landed, true) {
            main.request_focus();
        }
        if main.clicked() {
            self.focus = Focus::First;
            self.page = Page::Game(game.found.id.clone());
            self.play(ui.ctx(), &game.found.id, None);
        }
        again.clicked()
    }

    /// `at` : place du défilé au centre de `area`.
    fn paint_reel(&mut self, ui: &mut Ui, area: Rect, reel: &[String], at: f32, stopped: bool) {
        // Tout charger dès le départ : une affiche vide gâcherait le défilé.
        for id in reel {
            if let Some(path) = self.game_mut(id).and_then(|g| g.cover().cloned()) {
                self.covers.get(ui.ctx(), &path, COVER_PIXELS);
            }
        }
        let clip = area.expand2(vec2(24.0, 0.0));
        let mut painter = ui.new_child(UiBuilder::new().max_rect(area));
        painter.set_clip_rect(clip.intersect(ui.clip_rect()));
        let height = area.height() - 12.0;
        let step = height * 2.0 / 3.0 * 0.92;
        let first = (at.floor() as usize).saturating_sub(SIDE);
        let mut seen: Vec<usize> = (first..reel.len().min(first + 2 * SIDE + 2)).collect();
        // Le plus près du centre en dernier, par-dessus les autres.
        seen.sort_by(|a, b| {
            let far = |i: &usize| (*i as f32 - at).abs();
            far(b).total_cmp(&far(a))
        });
        for i in seen {
            let Some(game) = self.game_mut(&reel[i]).cloned() else {
                continue;
            };
            let from = i as f32 - at;
            let near = 1.0 - from.abs().min(1.0);
            let high = height * (0.74 + 0.26 * near);
            let center = area.center() + vec2(from * step, 0.0);
            let cover = Rect::from_center_size(center, vec2(high * 2.0 / 3.0, high));
            self.paint_cover(&painter, cover, &game);
            let shade = Color32::from_black_alpha((165.0 * (1.0 - near)) as u8);
            let radius = self.theme.rounding;
            painter.painter().rect_filled(cover, radius, shade);
            if stopped && near > 0.99 {
                let stroke = Stroke::new(3.0, self.theme.accent);
                let painter = painter.painter();
                painter.rect_stroke(cover, radius, stroke, StrokeKind::Outside);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reel_stops_on_a_game_other_than_the_last() {
        assert!(reel(Vec::new(), None).is_empty());
        let ids = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>();
        assert_eq!(reel(ids(1), Some("0"))[SIDE + TURNS], "0");
        for count in [2, 3, 7, 60] {
            let mut seen = std::collections::HashSet::new();
            for _ in 0..count * 40 {
                let reel = reel(ids(count), Some("1"));
                assert_eq!(reel.len(), 2 * SIDE + TURNS + 1);
                assert_ne!(reel[SIDE + TURNS], "1");
                seen.insert(reel[SIDE + TURNS].clone());
            }
            // Tous les autres jeux peuvent sortir.
            assert!(seen.len() > (count - 1) / 2, "{count} : {}", seen.len());
        }
        assert_eq!(position(0.0), SIDE as f32);
        assert_eq!(position(1.0), (SIDE + TURNS) as f32);
    }

    #[test]
    fn games_go_to_their_pool() {
        let game = |installed: bool, last: Option<u64>, minutes: Option<u64>| -> Game {
            serde_json::from_value(serde_json::json!({
                "id": "1", "name": "A", "install_dir": "", "launch": { "Uri": "x" },
                "source": "Steam", "installed": installed,
                "last_played": last, "playtime": minutes,
            }))
            .unwrap()
        };
        let now = 100 * 86_400;
        assert!(fits(&game(true, None, None), Pool::Installed, now));
        assert!(!fits(&game(false, None, None), Pool::Installed, now));
        assert!(fits(&game(false, None, Some(0)), Pool::Never, now));
        assert!(!fits(&game(true, None, Some(90)), Pool::Never, now));
        assert!(fits(
            &game(true, Some(30 * 86_400), None),
            Pool::Forgotten,
            now
        ));
        assert!(!fits(
            &game(true, Some(90 * 86_400), None),
            Pool::Forgotten,
            now
        ));
        assert!(!fits(&game(true, None, None), Pool::Forgotten, now));
    }
}

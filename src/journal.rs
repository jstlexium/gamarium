//! Page « Carnet » : calendrier des parties et bilan du mois.

use crate::library::{self, Game};
use crate::{App, HERO_PIXELS, Page, TILE_PIXELS, crop_hero, duration};
use eframe::egui::{
    self, Align2, Color32, FontId, Rect, RichText, Role, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::mpsc::channel;
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

const MONTHS: [&str; 12] = [
    "Janvier",
    "Février",
    "Mars",
    "Avril",
    "Mai",
    "Juin",
    "Juillet",
    "Août",
    "Septembre",
    "Octobre",
    "Novembre",
    "Décembre",
];
const WEEK: [&str; 7] = ["Lun", "Mar", "Mer", "Jeu", "Ven", "Sam", "Dim"];
const WIDTH: f32 = 980.0;
const CARD_HEIGHT: f32 = 236.0;
const DAY_HEIGHT: f32 = 78.0;
/// Fond du bilan, le même dans tous les thèmes : son texte est toujours blanc.
const DARK: Color32 = Color32::from_rgb(0x16, 0x13, 0x20);
/// Un jeu ouvert par erreur n'est pas une partie.
const SHORTEST: u64 = 60;

/// Une partie : heure de début (secondes Unix) et durée en secondes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub at: u64,
    pub seconds: u64,
}

/// Ajoute du temps à la partie commencée à `at`.
pub fn add(sessions: &mut Vec<Session>, at: u64, seconds: u64) {
    match sessions.last_mut() {
        Some(last) if last.at == at => last.seconds += seconds,
        _ => sessions.push(Session { at, seconds }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Date {
    year: i32,
    month: u32,
    day: u32,
}

impl Date {
    pub fn month(self) -> (i32, u32) {
        (self.year, self.month)
    }
}

pub fn today() -> Date {
    local(library::now())
}

/// Date à l'heure de ce PC.
fn local(unix: u64) -> Date {
    // Windows compte par 100 ns depuis 1601.
    let ticks = (unix + 11_644_473_600) * 10_000_000;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: structures de nombres, lues et remplies par Windows. Fuseau nul : celui du PC.
    let time = unsafe {
        let (mut utc, mut time): (SYSTEMTIME, SYSTEMTIME) = std::mem::zeroed();
        FileTimeToSystemTime(&file, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut time);
        time
    };
    Date {
        year: time.wYear.into(),
        month: time.wMonth.into(),
        day: time.wDay.into(),
    }
}

/// Jours depuis le 1er janvier 1970 pour le premier du mois.
pub fn first_day(year: i32, month: u32) -> i64 {
    // L'année commence en mars : le 29 février tombe à la fin.
    let year = i64::from(year) - i64::from(month < 3);
    let months = i64::from((month + 9) % 12);
    let leaps = year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
    year * 365 + leaps + (months * 153 + 2) / 5 - 719_468
}

/// Nombre de cases vides avant le premier du mois, et nombre de jours.
fn shape(year: i32, month: u32) -> (usize, u32) {
    let first = first_day(year, month);
    let (next_year, next) = shift((year, month), 1);
    // Le 1er janvier 1970 était un jeudi.
    let empty = (first + 3).rem_euclid(7) as usize;
    (empty, (first_day(next_year, next) - first) as u32)
}

fn shift((year, month): (i32, u32), by: i32) -> (i32, u32) {
    let months = year * 12 + month as i32 - 1 + by;
    (months.div_euclid(12), months.rem_euclid(12) as u32 + 1)
}

/// Temps par jeu (indice dans la bibliothèque), le plus joué d'abord.
type Played = Vec<(usize, u64)>;

#[derive(Debug, Default, PartialEq)]
struct Review {
    days: BTreeMap<u32, Played>,
    games: Played,
    longest: Option<(usize, u64)>,
    /// Plus longue suite de jours joués dans le mois.
    streak: u32,
}

/// Une partie qui passe minuit compte pour le jour où elle a commencé. Un jeu masqué n'apparaît
/// pas : le bilan est fait pour être montré.
fn review(games: &[Game], month: (i32, u32), date: impl Fn(u64) -> Date) -> Review {
    let mut review = Review::default();
    let add = |played: &mut Played, game, seconds| match played.iter_mut().find(|p| p.0 == game) {
        Some(played) => played.1 += seconds,
        None => played.push((game, seconds)),
    };
    for (i, game) in games.iter().enumerate().filter(|(_, g)| !g.hidden) {
        for session in game.sessions.iter().filter(|s| s.seconds >= SHORTEST) {
            let date = date(session.at);
            if date.month() != month {
                continue;
            }
            add(review.days.entry(date.day).or_default(), i, session.seconds);
            add(&mut review.games, i, session.seconds);
            if review.longest.is_none_or(|(_, s)| session.seconds > s) {
                review.longest = Some((i, session.seconds));
            }
        }
    }
    for played in review.days.values_mut().chain([&mut review.games]) {
        played.sort_by_key(|(_, seconds)| u64::MAX - seconds);
    }
    let (mut run, mut before) = (0, None);
    for &day in review.days.keys() {
        run = if before == Some(day - 1) { run + 1 } else { 1 };
        before = Some(day);
        review.streak = review.streak.max(run);
    }
    review
}

fn total(played: &Played) -> u64 {
    played.iter().map(|(_, seconds)| seconds).sum()
}

impl App {
    pub fn journal_page(&mut self, ui: &mut Ui) {
        self.finish_snapshot(ui.ctx());
        let today = today();
        let review = review(&self.library.games, self.month, local);
        let width = ui.available_width().min(WIDTH);
        let mut copy = false;
        ui.allocate_ui(vec2(width, 0.0), |ui| {
            ui.horizontal(|ui| {
                let (year, month) = self.month;
                let title = format!("{} {year}", MONTHS[month as usize - 1]);
                ui.label(RichText::new(title).font(self.bold(1.7)));
                let step = |ui: &mut Ui, text, name, enabled| {
                    let button = egui::Button::new(text).frame(false);
                    let button = ui.add_enabled(enabled, button.min_size(vec2(30.0, 30.0)));
                    button.widget_info(|| egui::WidgetInfo::labeled(Role::Button, enabled, name));
                    button.clicked()
                };
                if step(ui, "‹", "Mois précédent", true) {
                    self.month = shift(self.month, -1);
                }
                if step(ui, "›", "Mois suivant", self.month < today.month()) {
                    self.month = shift(self.month, 1);
                }
                if review.games.is_empty() {
                    return;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let done = ui.input(|i| i.time) < self.copied_at + 2.0;
                    let label = if done {
                        "Copié : Ctrl+V dans Discord"
                    } else {
                        "Copier pour Discord"
                    };
                    // Pas d'infobulle : elle serait sur l'image copiée.
                    copy = ui.button(label).clicked();
                });
            });
        });
        ui.add_space(8.0);
        if review.games.is_empty() {
            let text = if self.library.games.iter().all(|g| g.sessions.is_empty()) {
                "Ton carnet commence aujourd'hui. Lance un jeu : la partie apparaît ici."
            } else {
                "Aucune partie ce mois-ci."
            };
            ui.colored_label(self.theme.weak(), text);
        } else {
            let card = self.review_card(ui, width, &review);
            if copy {
                let (sender, receiver) = channel();
                let ctx = ui.ctx().clone();
                ui.ctx().request_screenshot(move |image| {
                    let _ = sender.send(image);
                    ctx.request_repaint();
                });
                let seen = card.intersect(ui.ctx().content_rect());
                self.snapshot = Some((receiver, seen));
            }
        }
        ui.add_space(14.0);
        self.calendar(ui, width, &review, today);
        ui.add_space(14.0);
    }

    fn finish_snapshot(&mut self, ctx: &egui::Context) {
        let Some((receiver, rect)) = &self.snapshot else {
            return;
        };
        let Ok(image) = receiver.try_recv() else {
            return;
        };
        ctx.copy_image(image.region(rect, Some(ctx.pixels_per_point())));
        self.copied_at = ctx.input(|i| i.time);
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
        self.snapshot = None;
    }

    /// Bilan du mois, sur le bandeau du jeu le plus joué.
    fn review_card(&mut self, ui: &mut Ui, width: f32, review: &Review) -> Rect {
        let (rect, _) = ui.allocate_exact_size(vec2(width, CARD_HEIGHT), Sense::hover());
        let (best, seconds) = review.games[0];
        let game = self.library.games[best].clone();
        // Coins droits : l'image copiée n'a pas de coins vides.
        ui.painter().rect_filled(rect, 0, DARK);
        let hero = game.found.hero.as_ref();
        if let Some(hero) = hero.and_then(|p| self.covers.get(ui.ctx(), p, HERO_PIXELS)) {
            let uv = crop_hero(hero.resolution_vec2(), rect.size());
            let tint = Color32::from_gray(48);
            ui.painter().image(hero.id(), rect, uv, tint);
        }
        let cover = Rect::from_min_size(rect.min + vec2(24.0, 24.0), vec2(125.0, 188.0));
        self.paint_cover(ui, cover, &game);
        let (white, soft) = (Color32::WHITE, Color32::from_white_alpha(190));
        let small = FontId::proportional(self.theme.font_size * 0.85);
        let left = cover.right() + 26.0;
        let painter = ui.painter().with_clip_rect(rect);
        let (year, month) = self.month;
        let title = format!("{} {year}", MONTHS[month as usize - 1].to_uppercase());
        let at = pos2(left, rect.top() + 26.0);
        painter.text(at, Align2::LEFT_TOP, title, self.bold(0.9), soft);
        let at = rect.right_top() + vec2(-22.0, 26.0);
        painter.text(at, Align2::RIGHT_TOP, "Gamarium", self.bold(0.9), soft);
        let time = duration(total(&review.games) / 60);
        let at = pos2(left, rect.top() + 46.0);
        let time = painter.text(at, Align2::LEFT_TOP, time, self.bold(3.0), white);
        let (days, count) = (review.days.len(), review.games.len());
        let plural = |n: usize| if n > 1 { "s" } else { "" };
        let text = format!(
            "de jeu, sur {days} jour{} et {count} jeu{}",
            plural(days),
            if count > 1 { "x" } else { "" }
        );
        let at = time.right_bottom() + vec2(12.0, -9.0);
        painter.text(at, Align2::LEFT_BOTTOM, text, small.clone(), soft);

        let name = |i: usize| self.library.games[i].name().to_owned();
        let (long, longest) = review.longest.unwrap_or((best, seconds));
        let streak = review.streak as usize;
        let facts = [
            ("JEU DU MOIS", name(best), duration(seconds / 60)),
            ("PLUS LONGUE PARTIE", duration(longest / 60), name(long)),
            (
                "SÉRIE",
                format!("{streak} jour{}", plural(streak)),
                "d'affilée".into(),
            ),
        ];
        let column = (rect.right() - 22.0 - left) / facts.len() as f32;
        for (i, (label, value, detail)) in facts.into_iter().enumerate() {
            let at = pos2(left + column * i as f32, rect.bottom() - 82.0);
            painter.text(at, Align2::LEFT_TOP, label, self.bold(0.75), soft);
            let value = RichText::new(value).font(self.bold(1.25)).color(white);
            self.text_line(ui, at + vec2(0.0, 28.0), column - 16.0, value);
            let detail = RichText::new(detail).font(small.clone()).color(soft);
            self.text_line(ui, at + vec2(0.0, 50.0), column - 16.0, detail);
        }
        rect
    }

    /// Une case par jour, illustrée par le jeu le plus joué. Un clic ouvre ce jeu.
    fn calendar(&mut self, ui: &mut Ui, width: f32, review: &Review, today: Date) {
        let gap = 6.0;
        let cell = vec2((width - 6.0 * gap) / 7.0, DAY_HEIGHT);
        let (empty, days) = shape(self.month.0, self.month.1);
        let weeks = (empty + days as usize).div_ceil(7);
        let height = 24.0 + weeks as f32 * (DAY_HEIGHT + gap);
        let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let small = FontId::proportional(self.theme.font_size * 0.85);
        for (i, name) in WEEK.iter().enumerate() {
            let at = area.min + vec2(i as f32 * (cell.x + gap) + 2.0, 0.0);
            let color = self.theme.weak();
            ui.painter()
                .text(at, Align2::LEFT_TOP, name, small.clone(), color);
        }
        for day in 1..=days {
            let slot = empty + day as usize - 1;
            let at = vec2(
                (slot % 7) as f32 * (cell.x + gap),
                24.0 + (slot / 7) as f32 * (DAY_HEIGHT + gap),
            );
            let rect = Rect::from_min_size(area.min + at, cell);
            let radius = self.theme.rounding.min(8);
            let date = (self.month.0, self.month.1, day);
            let now = date == (today.year, today.month, today.day);
            let edge = if now {
                self.theme.accent
            } else {
                self.theme.border()
            };
            let corner = rect.min + vec2(9.0, 7.0);
            let Some(played) = review.days.get(&day) else {
                let fill = self.theme.card.gamma_multiply(0.5);
                let painter = ui.painter();
                painter.rect(
                    rect,
                    radius,
                    fill,
                    Stroke::new(1.0, edge),
                    StrokeKind::Inside,
                );
                let color = self.theme.weak();
                painter.text(corner, Align2::LEFT_TOP, day, small.clone(), color);
                continue;
            };
            let game = self.library.games[played[0].0].clone();
            let response = ui.interact(rect, ui.scope_id().with(("jour", day)), Sense::click());
            response.widget_info(|| {
                let label = format!("{day} : {}", game.name());
                egui::WidgetInfo::labeled(Role::Button, true, label)
            });
            let lit = response.hovered() || response.has_focus();
            ui.painter().rect_filled(rect, radius, DARK);
            let art = game.found.hero.as_ref().or(game.cover());
            if let Some(art) = art.and_then(|p| self.covers.get(ui.ctx(), p, TILE_PIXELS)) {
                egui::Image::new(&art)
                    .uv(crop_hero(art.resolution_vec2(), rect.size()))
                    .tint(Color32::from_gray(if lit { 170 } else { 105 }))
                    .corner_radius(radius)
                    .paint_at(ui, rect);
            }
            let edge = if lit { self.theme.accent } else { edge };
            let stroke = Stroke::new(if lit || now { 2.0 } else { 1.0 }, edge);
            let painter = ui.painter();
            painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
            painter.text(
                corner,
                Align2::LEFT_TOP,
                day,
                self.bold(0.9),
                Color32::WHITE,
            );
            let time = duration(total(played) / 60);
            let at = rect.max - vec2(9.0, 7.0);
            painter.text(
                at,
                Align2::RIGHT_BOTTOM,
                time,
                self.bold(0.95),
                Color32::WHITE,
            );
            if response.clicked() {
                self.page = Page::Game(game.found.id.clone());
            }
            response.on_hover_ui(|ui| {
                for (game, seconds) in played {
                    let name = self.library.games[*game].name();
                    ui.label(format!("{name}  ·  {}", duration(seconds / 60)));
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(name: &str, sessions: &[(u64, u64)]) -> Game {
        let mut game: Game = serde_json::from_value(serde_json::json!({
            "id": name, "name": name, "install_dir": "", "launch": { "Uri": "x" },
            "source": "Steam", "installed": true,
        }))
        .unwrap();
        for (at, seconds) in sessions {
            add(&mut game.sessions, *at, *seconds);
        }
        game
    }

    #[test]
    fn months_have_the_right_shape() {
        // Mardi 1er décembre 2026, dimanche 1er février 2026, jeudi 1er février 2024 (bissextile).
        assert_eq!(shape(2026, 12), (1, 31));
        assert_eq!(shape(2026, 2), (6, 28));
        assert_eq!(shape(2024, 2), (3, 29));
        assert_eq!(first_day(1970, 1), 0);
        assert_eq!(shift((2026, 12), 1), (2027, 1));
        assert_eq!(shift((2026, 1), -1), (2025, 12));
    }

    #[test]
    fn local_date_is_near_utc() {
        // 15 juin 2026 à midi UTC : le 15 partout, sauf aux fuseaux extrêmes.
        let noon = (first_day(2026, 6) as u64 + 14) * 86_400 + 43_200;
        let date = local(noon);
        assert_eq!((date.month(), date.day), ((2026, 6), 15));
    }

    #[test]
    fn a_session_grows_and_the_next_one_is_apart() {
        let game = game("A", &[(100, 5), (100, 5), (900, 5)]);
        let session = |at, seconds| Session { at, seconds };
        assert_eq!(game.sessions, [session(100, 10), session(900, 5)]);
    }

    #[test]
    fn review_of_a_month() {
        // Pour l'essai, `at` vaut le jour du mois ; à partir de 100, le mois suivant.
        let date = |at: u64| Date {
            year: 2026,
            month: if at < 100 { 12 } else { 13 },
            day: at as u32,
        };
        let mut secret = game("Secret", &[(9, 9000)]);
        secret.hidden = true;
        let games = [
            game("A", &[(1, 600), (2, 600), (3, 30), (101, 9000)]),
            game("B", &[(2, 1500), (5, 60)]),
            secret,
        ];
        let review = review(&games, (2026, 12), date);
        assert_eq!(review.games, [(1, 1560), (0, 1200)]);
        assert_eq!(review.days[&2], [(1, 1500), (0, 600)]);
        assert_eq!(review.days.keys().collect::<Vec<_>>(), [&1, &2, &5]);
        assert_eq!(review.longest, Some((1, 1500)));
        assert_eq!(review.streak, 2);
    }
}

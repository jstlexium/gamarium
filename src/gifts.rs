//! Page « Jeux gratuits » : les cadeaux d'Epic du moment, et ceux qui arrivent.

use crate::banners;
use crate::journal::first_day;
use crate::library;
use crate::stores::download;
use crate::{App, COVER_PIXELS, Page, RowIcon, crop};
use eframe::egui::{
    self, Align2, Color32, FontId, Rect, RichText, Role, Sense, Stroke, StrokeKind, Ui, vec2,
};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

const URL: &str = "https://store-site-backend-static.ak.epicgames.com/freeGamesPromotions?locale=fr&country=FR&allowCountries=FR";
/// Adresse de repli : tous les cadeaux du moment.
const STORE: &str = "https://store.epicgames.com/fr/free-games";
const REFRESH: Duration = Duration::from_secs(3600);
const WIDTH: f32 = 200.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Gift {
    title: String,
    url: String,
    poster: Option<String>,
    cover: Option<PathBuf>,
    /// Heures Unix.
    from: u64,
    until: u64,
}

/// « 2026-12-27T16:00:00.000Z » en heure Unix.
fn unix(text: &str) -> Option<u64> {
    let numbers: Option<Vec<i64>> = text
        .get(..19)?
        .split(['-', 'T', ':'])
        .map(|n| n.parse().ok())
        .collect();
    let [year, month, day, hour, minute, second] = numbers?[..] else {
        return None;
    };
    let month = u32::try_from(month).ok().filter(|m| (1..=12).contains(m))?;
    let days = first_day(year.try_into().ok()?, month) + day - 1;
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()
}

/// Une simple promotion est dans la même liste : seul un prix ramené à 0 % est un cadeau.
fn read(answer: &Value) -> Option<Vec<Gift>> {
    let games = answer["data"]["Catalog"]["searchStore"]["elements"].as_array()?;
    let gift = |game: &Value| {
        let offers = &game["promotions"];
        let (from, until) = ["promotionalOffers", "upcomingPromotionalOffers"]
            .iter()
            .filter_map(|kind| offers[*kind].as_array())
            .flatten()
            .filter_map(|group| group["promotionalOffers"].as_array())
            .flatten()
            .filter(|o| o["discountSetting"]["discountPercentage"] == 0)
            .find_map(|o| {
                Some((
                    unix(o["startDate"].as_str()?)?,
                    unix(o["endDate"].as_str()?)?,
                ))
            })?;
        let slug = [&game["offerMappings"], &game["catalogNs"]["mappings"]]
            .into_iter()
            .filter_map(|m| m[0]["pageSlug"].as_str())
            .chain(game["productSlug"].as_str())
            .map(|slug| slug.trim_end_matches("/home"))
            .find(|slug| {
                let safe = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
                !slug.is_empty() && slug.bytes().all(safe)
            });
        let kind = match game["offerType"].as_str() {
            Some("BUNDLE") => "bundles",
            _ => "p",
        };
        let poster = game["keyImages"].as_array().into_iter().flatten();
        let poster = poster
            .filter(|i| i["type"] == "OfferImageTall")
            .find_map(|i| i["url"].as_str())
            .filter(|url| url.starts_with("https://"));
        Some(Gift {
            title: game["title"].as_str()?.into(),
            url: slug.map_or(STORE.into(), |s| {
                format!("https://store.epicgames.com/fr/{kind}/{s}")
            }),
            poster: poster.map(String::from),
            cover: None,
            from,
            until,
        })
    };
    let mut gifts: Vec<Gift> = games.iter().filter_map(gift).collect();
    gifts.sort_by_key(|g| (g.from, g.until));
    Some(gifts)
}

fn fetch(images: &Path) -> Option<Vec<Gift>> {
    let file = images.join("cadeaux.json");
    download(URL, &file).ok()?;
    let mut gifts = read(&serde_json::from_slice(&fs::read(file).ok()?).ok()?)?;
    for gift in &mut gifts {
        let Some(url) = &gift.poster else { continue };
        let cover = images.join(format!("cadeau_{}", banners::key(&gift.title)));
        if cover.is_file() || download(url, &cover).is_ok() {
            gift.cover = Some(cover);
        }
    }
    // Affiches des cadeaux finis.
    for entry in fs::read_dir(images).into_iter().flatten().flatten() {
        let old = entry.file_name().to_string_lossy().starts_with("cadeau_")
            && !gifts
                .iter()
                .any(|g| g.cover.as_ref() == Some(&entry.path()));
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
    Some(gifts)
}

fn span(seconds: u64) -> String {
    match seconds / 60 {
        minutes @ 0..60 => format!("{} min", minutes.max(1)),
        minutes @ 60..2880 => format!("{} h", minutes / 60),
        minutes => format!("{} jours", minutes / 1440),
    }
}

impl App {
    /// Au plus une fois par heure.
    pub fn refresh_gifts(&mut self, ctx: &egui::Context) {
        if self.gifts_asked.is_some_and(|at| at.elapsed() < REFRESH) {
            return;
        }
        self.gifts_asked = Some(Instant::now());
        let (sender, receiver) = channel();
        let (images, ctx) = (self.data_dir.join("epic"), ctx.clone());
        thread::spawn(move || {
            // Hors ligne, la ligne du menu n'apparaît pas : rien à signaler.
            if let Some(gifts) = fetch(&images) {
                let _ = sender.send(gifts);
                ctx.request_repaint();
            }
        });
        self.gifts_coming = Some(receiver);
    }

    pub fn finish_gifts(&mut self) {
        match self.gifts_coming.as_ref().map(|r| r.try_recv()) {
            Some(Ok(gifts)) => self.gifts = gifts,
            Some(Err(TryRecvError::Disconnected)) => {}
            _ => return,
        }
        self.gifts_coming = None;
    }

    /// Cadeaux à prendre maintenant.
    pub fn open_gifts(&self) -> usize {
        if !self.library.enabled("Epic") {
            return 0;
        }
        let now = library::now();
        let open = |g: &&Gift| (g.from..g.until).contains(&now);
        self.gifts.iter().filter(open).count()
    }

    pub fn gifts_row(&mut self, ui: &mut Ui, count: usize) {
        let now = library::now();
        let art = self.gifts.iter().find(|g| g.from <= now && now < g.until);
        let art = art.and_then(|g| g.cover.clone());
        let icon = art.and_then(|p| self.covers.get(ui.ctx(), &p, COVER_PIXELS));
        let active = self.page == Page::Gifts;
        let icon = RowIcon::Image(icon);
        let count = count.to_string();
        if self
            .row(ui, active, icon, "Jeux gratuits", &count)
            .clicked()
        {
            self.page = Page::Gifts;
        }
    }

    pub fn gifts_page(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Jeux gratuits").font(self.bold(1.7)));
        let hint = "Offerts par Epic. Récupère-les sur sa page : ils restent à toi pour toujours.";
        ui.colored_label(self.theme.weak(), hint);
        let now = library::now();
        let gifts = self.gifts.iter().filter(|g| now < g.until).cloned();
        let (open, coming): (Vec<_>, Vec<_>) = gifts.partition(|g| g.from <= now);
        if open.is_empty() && coming.is_empty() {
            ui.add_space(12.0);
            ui.label("Rien pour l'instant.");
        }
        for (title, gifts, open) in [("MAINTENANT", open, true), ("BIENTÔT", coming, false)] {
            if gifts.is_empty() {
                continue;
            }
            self.section(ui, title);
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(18.0, 18.0);
                for gift in &gifts {
                    self.gift_card(ui, gift, open, now);
                }
            });
        }
    }

    fn gift_card(&mut self, ui: &mut Ui, gift: &Gift, open: bool, now: u64) {
        let size = vec2(WIDTH, WIDTH * 1.5 + 50.0);
        let sense = if open { Sense::click() } else { Sense::hover() };
        let (rect, card) = ui.allocate_exact_size(size, sense);
        let key = banners::key(&gift.title);
        let mut games = self.library.games.iter();
        let owned = games.any(|g| g.source == "Epic" && banners::key(&g.found.name) == key);
        let detail = match (open, owned) {
            (true, true) => "Déjà dans ta bibliothèque".into(),
            (true, false) => format!("Gratuit, encore {}", span(gift.until - now)),
            (false, _) => format!("Dans {}", span(gift.from - now)),
        };
        if open {
            card.widget_info(|| {
                let label = format!("{}, {detail}", gift.title);
                egui::WidgetInfo::labeled(Role::Button, true, label)
            });
        }
        let texture = gift.cover.as_ref();
        let texture = texture.and_then(|p| self.covers.get(ui.ctx(), p, COVER_PIXELS));
        let lit = open && (card.hovered() || card.has_focus());
        let cover = Rect::from_min_size(rect.min, vec2(WIDTH, WIDTH * 1.5));
        let radius = self.theme.rounding;
        ui.painter().rect_filled(cover, radius, self.theme.card);
        if let Some(texture) = texture {
            egui::Image::new(&texture)
                .uv(crop(texture.resolution_vec2(), cover.size()))
                .tint(Color32::from_gray(if open { 255 } else { 120 }))
                .corner_radius(radius)
                .paint_at(ui, cover);
        }
        let stroke = match lit {
            true => Stroke::new(2.0, self.theme.accent),
            false => Stroke::new(1.0, self.theme.border()),
        };
        let painter = ui.painter();
        painter.rect_stroke(cover, radius, stroke, StrokeKind::Inside);
        let small = FontId::proportional(self.theme.font_size * 0.85);
        let color = match open && !owned {
            true => self.theme.accent,
            false => self.theme.weak(),
        };
        let at = cover.left_bottom() + vec2(2.0, 28.0);
        painter.text(at, Align2::LEFT_TOP, detail, small, color);
        let title = RichText::new(&gift.title).font(self.bold(1.0));
        let at = cover.left_bottom() + vec2(2.0, 16.0);
        self.text_line(ui, at, WIDTH - 4.0, title);
        if open
            && card
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
        {
            ui.ctx().open_url(egui::OpenUrl::new_tab(&gift.url));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_free_games_are_gifts() {
        let offer = |percent: u32| {
            json!([{ "promotionalOffers": [{
                "startDate": "2026-12-26T16:00:00.000Z", "endDate": "2026-12-27T16:00:00.000Z",
                "discountSetting": { "discountPercentage": percent } }] }])
        };
        let games = json!([
            { "title": "Offert", "productSlug": "offert-1/home", "offerType": "OTHERS",
              "keyImages": [{ "type": "OfferImageTall", "url": "https://a/b.jpg" }],
              "promotions": { "promotionalOffers": offer(0), "upcomingPromotionalOffers": [] } },
            { "title": "En solde", "promotions": { "promotionalOffers": offer(50) } },
            { "title": "Sans promotion", "promotions": null },
            { "title": "Mystère", "productSlug": "[]",
              "promotions": { "promotionalOffers": [], "upcomingPromotionalOffers": offer(0) } },
        ]);
        let answer = json!({ "data": { "Catalog": { "searchStore": { "elements": games } } } });
        let gifts = read(&answer).unwrap();
        let names: Vec<_> = gifts.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(names, ["Offert", "Mystère"]);
        assert_eq!(gifts[0].url, "https://store.epicgames.com/fr/p/offert-1");
        assert_eq!(gifts[0].until - gifts[0].from, 86_400);
        assert_eq!(gifts[1].url, STORE);
        assert_eq!(read(&json!({})), None);
    }

    #[test]
    fn dates_and_spans() {
        assert_eq!(unix("1970-01-02T00:00:01.000Z"), Some(86_401));
        assert_eq!(unix("2026-12-27T16:00:00.000Z"), Some(1_798_387_200));
        assert_eq!(unix("2026-13-27T16:00:00.000Z"), None);
        assert_eq!(unix("demain"), None);
        assert_eq!(span(10), "1 min");
        assert_eq!(span(7300), "2 h");
        assert_eq!(span(3 * 86_400), "3 jours");
    }

    /// Réseau : `cargo test -- --ignored`
    #[test]
    #[ignore]
    fn gifts_of_the_moment() {
        let dir = library::test_dir("cadeaux");
        let gifts = fetch(&dir).unwrap();
        println!("{gifts:#?}");
        assert!(gifts.iter().all(|g| g.cover.is_some()));
        fs::remove_dir_all(dir).unwrap();
    }
}

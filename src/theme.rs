use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke};
use serde::{Deserialize, Deserializer};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const DEFAULT: &str = "Violet";
/// Dans l'ordre d'affichage.
const BUILT_IN: [(&str, &str); 10] = [
    ("Noël", include_str!("../themes/Noël.toml")),
    (DEFAULT, include_str!("../themes/Violet.toml")),
    ("Ambre", include_str!("../themes/Ambre.toml")),
    ("Noir", include_str!("../themes/Noir.toml")),
    ("Nuit", include_str!("../themes/Nuit.toml")),
    ("Citron", include_str!("../themes/Citron.toml")),
    ("Sakura", include_str!("../themes/Sakura.toml")),
    ("Clair", include_str!("../themes/Clair.toml")),
    ("Lavande", include_str!("../themes/Lavande.toml")),
    ("Papier", include_str!("../themes/Papier.toml")),
];
/// Thèmes de la première version, retirés s'ils n'ont pas été modifiés.
const RETIRED: [(&str, &str); 4] = [
    ("Sombre", include_str!("../themes/anciens/Sombre.toml")),
    (
        "Nuit bleue",
        include_str!("../themes/anciens/Nuit bleue.toml"),
    ),
    ("Clair", include_str!("../themes/anciens/Clair.toml")),
    ("Retro", include_str!("../themes/anciens/Retro.toml")),
];

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub dark: bool,
    #[serde(deserialize_with = "color")]
    pub background: Color32,
    #[serde(deserialize_with = "color")]
    pub panel: Color32,
    #[serde(deserialize_with = "color")]
    pub card: Color32,
    #[serde(deserialize_with = "color")]
    pub text: Color32,
    #[serde(deserialize_with = "color")]
    pub accent: Color32,
    pub rounding: u8,
    pub spacing: f32,
    pub cover_width: f32,
    pub font_size: f32,
    pub font: Option<PathBuf>,
    pub background_image: Option<PathBuf>,
    /// Décor de Noël, voir `noel.rs`.
    pub noel: bool,
}

fn color<'de, D: Deserializer<'de>>(d: D) -> Result<Color32, D::Error> {
    let text = String::deserialize(d)?;
    Color32::from_hex(&text)
        .map_err(|_| serde::de::Error::custom(format!("couleur invalide : {text}")))
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            dark: true,
            background: Color32::from_rgb(0x0c, 0x0a, 0x14),
            panel: Color32::from_rgb(0x16, 0x14, 0x1d),
            card: Color32::from_rgb(0x24, 0x23, 0x2c),
            text: Color32::from_rgb(0xf0, 0xf0, 0xf1),
            accent: Color32::from_rgb(0xa7, 0x8b, 0xfa),
            rounding: 10,
            spacing: 18.0,
            cover_width: 170.0,
            font_size: 14.0,
            font: None,
            background_image: None,
            noel: false,
        }
    }
}

impl Theme {
    #[allow(clippy::manual_clamp)]
    fn parse(text: &str, dir: &Path) -> Result<Self, String> {
        let mut theme: Theme = toml::from_str(text).map_err(|e| e.to_string())?;
        // Bornes contre les valeurs absurdes. Pas clamp() : il laisserait passer NaN.
        theme.spacing = theme.spacing.max(0.0).min(60.0);
        theme.cover_width = theme.cover_width.max(80.0).min(400.0);
        theme.font_size = theme.font_size.max(8.0).min(32.0);
        theme.font = theme.font.map(|p| dir.join(p));
        theme.background_image = theme.background_image.map(|p| dir.join(p));
        Ok(theme)
    }

    pub fn load(dir: &Path, name: &str) -> Result<Self, String> {
        fs::read_to_string(dir.join(format!("{name}.toml")))
            .map_err(|e| e.to_string())
            .and_then(|text| Self::parse(&text, dir))
            .map_err(|e| format!("Thème {name} : {e}"))
    }

    pub fn weak(&self) -> Color32 {
        self.text.gamma_multiply(0.6)
    }

    pub fn border(&self) -> Color32 {
        self.text.gamma_multiply(0.1)
    }

    /// Texte lisible posé sur la couleur d'accent.
    pub fn on_accent(&self) -> Color32 {
        if self.accent.intensity() > 0.45 {
            Color32::from_rgb(0x12, 0x10, 0x1a)
        } else {
            Color32::WHITE
        }
    }

    pub fn apply(&self, ctx: &egui::Context) -> Result<(), String> {
        let mut visuals = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let radius = CornerRadius::same(self.rounding);
        visuals.override_text_color = Some(self.text);
        visuals.panel_fill = self.background;
        // Fenêtres et menus restent opaques, même si le thème a des panneaux transparents.
        visuals.window_fill = self.panel.to_opaque();
        visuals.window_corner_radius = radius;
        visuals.menu_corner_radius = radius;
        visuals.extreme_bg_color = self.background.to_opaque();
        visuals.selection.bg_fill = self.accent.gamma_multiply(0.35);
        visuals.selection.stroke = Stroke::new(1.0, self.text);
        visuals.hyperlink_color = self.accent;
        let w = &mut visuals.widgets;
        for state in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            state.corner_radius = radius;
        }
        w.noninteractive.bg_stroke = Stroke::new(1.0, self.border());
        for state in [&mut w.inactive, &mut w.open] {
            state.bg_fill = self.card;
            state.weak_bg_fill = self.card;
            state.bg_stroke = Stroke::new(1.0, self.border());
        }
        for state in [&mut w.hovered, &mut w.active] {
            state.weak_bg_fill = self.card;
            state.bg_stroke = Stroke::new(1.0, self.accent);
        }

        ctx.set_theme(if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        ctx.all_styles_mut(|style| {
            style.visuals = visuals.clone();
            style.spacing.button_padding = egui::vec2(12.0, 7.0);
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            for (text_style, font) in &mut style.text_styles {
                font.size = match text_style {
                    egui::TextStyle::Heading => self.font_size * 1.4,
                    egui::TextStyle::Small => self.font_size * 0.8,
                    _ => self.font_size,
                };
            }
        });

        let mut fonts = FontDefinitions::default();
        let mut result = Ok(());
        let base = fonts.families[&FontFamily::Proportional].clone();
        let mut add = |family: FontFamily, bytes: Option<Vec<u8>>| {
            let mut names = base.clone();
            if let Some(bytes) = bytes {
                let name = family.to_string();
                fonts
                    .font_data
                    .insert(name.clone(), Arc::new(FontData::from_owned(bytes)));
                names.insert(0, name);
            }
            fonts.families.insert(family, names);
        };
        let (regular, bold) = match &self.font {
            Some(path) => {
                let bytes = fs::read(path)
                    .map_err(|e| e.to_string())
                    .and_then(|b| {
                        usable_font(&b)
                            .then_some(b)
                            .ok_or("fichier invalide".into())
                    })
                    .map_err(|e| result = Err(format!("Police {} : {e}", path.display())))
                    .ok();
                (bytes.clone(), bytes)
            }
            None => {
                let windows = std::env::var_os("WINDIR").unwrap_or("C:\\Windows".into());
                let read = |name| fs::read(Path::new(&windows).join("Fonts").join(name)).ok();
                (read("segoeui.ttf"), read("segoeuib.ttf"))
            }
        };
        add(FontFamily::Proportional, regular);
        add(bold_family(), bold);
        ctx.set_fonts(fonts);
        result
    }
}

/// egui panique sur une police illisible : on l'essaie d'abord dans un contexte jetable.
fn usable_font(bytes: &[u8]) -> bool {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "essai".into(),
        Arc::new(FontData::from_owned(bytes.to_vec())),
    );
    for names in fonts.families.values_mut() {
        names.insert(0, "essai".into());
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.label("Aé");
        });
        output.textures_delta.clear();
    }))
    .is_ok()
}

pub fn bold_family() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Crée le dossier avec les thèmes fournis, sans toucher à ceux que l'utilisateur a faits ou modifiés.
pub fn install(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    for (name, text) in RETIRED {
        let path = dir.join(format!("{name}.toml"));
        if fs::read_to_string(&path).is_ok_and(|current| current == text) {
            fs::remove_file(path)?;
        }
    }
    for (name, text) in BUILT_IN {
        let path = dir.join(format!("{name}.toml"));
        if !path.exists() {
            fs::write(path, text)?;
        }
    }
    Ok(())
}

pub fn list(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .filter_map(|p| Some(p.file_stem()?.to_str()?.to_string()))
        .collect();
    // Thèmes fournis d'abord, puis ceux de l'utilisateur.
    names.sort_by_cached_key(|name| {
        let rank = BUILT_IN.iter().position(|(n, _)| n == name);
        (rank.unwrap_or(BUILT_IN.len()), name.clone())
    });
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_themes_are_valid() {
        for (name, text) in BUILT_IN {
            Theme::parse(text, Path::new("")).unwrap_or_else(|e| panic!("{name} : {e}"));
        }
    }

    #[test]
    fn install_replaces_only_untouched_old_themes() {
        let dir = std::env::temp_dir().join(format!("gamarium-themes-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Sombre.toml"), RETIRED[0].1).unwrap();
        fs::write(dir.join("Clair.toml"), RETIRED[2].1).unwrap();
        fs::write(dir.join("Retro.toml"), "rounding = 3").unwrap();
        install(&dir).unwrap();
        let names = list(&dir);
        let clair = fs::read_to_string(dir.join("Clair.toml")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!((names[0].as_str(), names.len()), ("Noël", 11));
        assert_eq!(names[10], "Retro");
        assert_ne!(clair, RETIRED[2].1);
    }

    #[test]
    fn broken_font_is_rejected() {
        assert!(!usable_font(b"pas une police"));
        assert!(usable_font(
            &fs::read("C:\\Windows\\Fonts\\segoeui.ttf").unwrap()
        ));
    }

    #[test]
    fn bad_values() {
        let parse = |text| Theme::parse(text, Path::new("C:\\t"));
        assert!(parse("accent = \"rouge\"").is_err());
        assert!(parse("acent = \"#ffffff\"").is_err());
        let theme = parse("cover_width = nan\nspacing = -5\nbackground_image = \"a.jpg\"").unwrap();
        assert_eq!((theme.cover_width, theme.spacing), (80.0, 0.0));
        assert_eq!(theme.background_image, Some("C:\\t\\a.jpg".into()));
    }
}

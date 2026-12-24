//! Réglages graphiques des émulateurs, changés directement dans leur fichier.

use crate::emulation::PRESETS;
use crate::library::Emulator;
use crate::session;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// Nom et explication des profils, du plus léger au plus lourd.
pub fn profiles(emulator: &Emulator) -> [(&'static str, &'static str); 3] {
    let best = match known(emulator) {
        // Consoles à basse définition : même agrandie 8 fois, l'image reste sous la 4K.
        Some("melonDS" | "Azahar" | "DuckStation") => (
            "Qualité",
            "Image très nette, demande une bonne carte graphique.",
        ),
        _ => (
            "Haute qualité",
            "Image en 4K ou plus, demande une très bonne carte graphique.",
        ),
    };
    [
        ("Rapide", "Pour un PC modeste, ou un jeu qui rame."),
        ("Équilibré", "Image nette en 1080p, pour la plupart des PC."),
        best,
    ]
}

pub struct Setting {
    pub label: &'static str,
    /// Section du fichier. Vide : premier niveau d'un fichier JSON.
    section: &'static str,
    key: &'static str,
    /// Nom affiché et valeur écrite dans le fichier.
    pub choices: &'static [(&'static str, &'static str)],
    /// Valeur de chaque profil, dans l'ordre de `profiles`.
    profiles: [&'static str; 3],
}

const fn setting(
    label: &'static str,
    section: &'static str,
    key: &'static str,
    choices: &'static [(&'static str, &'static str)],
    profiles: [&'static str; 3],
) -> Setting {
    Setting {
        label,
        section,
        key,
        choices,
        profiles,
    }
}

const RESOLUTION: &str = "Résolution";
const SCALES: &[(&str, &str)] = &[
    ("Console d'origine", "1"),
    ("2 fois plus nette", "2"),
    ("3 fois plus nette", "3"),
    ("4 fois plus nette", "4"),
    ("5 fois plus nette", "5"),
    ("6 fois plus nette", "6"),
    ("8 fois plus nette", "8"),
    ("10 fois plus nette", "10"),
];
const DISTANCE: &str = "Netteté des textures au loin";
const YES_NO: &[(&str, &str)] = &[("Oui", "true"), ("Non", "false")];

const MELONDS: &[Setting] = &[
    setting(
        "Calcul de l'image",
        "3D",
        "Renderer",
        &[
            ("Processeur (résolution d'origine)", "0"),
            ("Carte graphique", "1"),
            ("Carte graphique, plus précis", "2"),
        ],
        ["0", "1", "1"],
    ),
    setting(RESOLUTION, "3D.GL", "ScaleFactor", SCALES, ["1", "4", "8"]),
];
const AZAHAR: &[Setting] = &[
    setting(
        RESOLUTION,
        "Renderer",
        "resolution_factor",
        SCALES,
        ["1", "4", "8"],
    ),
    setting(
        "Lissage des textures",
        "Renderer",
        "texture_filter",
        &[
            ("Aucun", "0"),
            ("Anime4K", "1"),
            ("Bicubique", "2"),
            ("ScaleForce", "3"),
            ("xBRZ", "4"),
            ("MMPX", "5"),
        ],
        ["0", "0", "1"],
    ),
    setting(
        "Moins de saccades (défauts d'image possibles)",
        "Renderer",
        "async_shader_compilation",
        YES_NO,
        ["true", "true", "false"],
    ),
];
const RYUJINX: &[Setting] = &[
    setting(
        RESOLUTION,
        "",
        "res_scale",
        &[
            ("Console d'origine", "1"),
            ("2 fois plus nette", "2"),
            ("3 fois plus nette", "3"),
            ("4 fois plus nette", "4"),
        ],
        ["1", "2", "3"],
    ),
    setting(
        "Bords lissés",
        "",
        "anti_aliasing",
        &[
            ("Non", "\"None\""),
            ("FXAA, léger", "\"Fxaa\""),
            ("SMAA faible", "\"SmaaLow\""),
            ("SMAA moyen", "\"SmaaMedium\""),
            ("SMAA élevé", "\"SmaaHigh\""),
            ("SMAA ultra", "\"SmaaUltra\""),
        ],
        ["\"None\"", "\"Fxaa\"", "\"SmaaHigh\""],
    ),
    setting(
        "Agrandissement de l'image",
        "",
        "scaling_filter",
        &[
            ("Normal", "\"Bilinear\""),
            ("Pixels bruts", "\"Nearest\""),
            ("FSR, plus net", "\"Fsr\""),
            ("Surface", "\"Area\""),
        ],
        ["\"Fsr\"", "\"Fsr\"", "\"Fsr\""],
    ),
    setting(
        DISTANCE,
        "",
        "max_anisotropy",
        &[
            ("Choix du jeu", "-1"),
            ("2x", "2"),
            ("4x", "4"),
            ("8x", "8"),
            ("16x", "16"),
        ],
        ["-1", "8", "16"],
    ),
];
const DOLPHIN: &[Setting] = &[
    setting(
        RESOLUTION,
        "Settings",
        "InternalResolution",
        SCALES,
        ["1", "3", "6"],
    ),
    setting(
        "Bords lissés",
        "Settings",
        "MSAA",
        &[("Non", "1"), ("2x", "2"), ("4x", "4"), ("8x", "8")],
        ["1", "1", "4"],
    ),
    setting(
        "Saccades au premier passage",
        "Settings",
        "ShaderCompilationMode",
        &[
            ("Réglage d'origine", "0"),
            ("Réduites, exact, très lourd", "1"),
            ("Réduites, carte graphique correcte", "2"),
            ("Réduites, objets parfois en retard", "3"),
        ],
        ["3", "2", "2"],
    ),
];
const PCSX2: &[Setting] = &[
    setting(
        RESOLUTION,
        "EmuCore/GS",
        "upscale_multiplier",
        SCALES,
        ["1", "3", "6"],
    ),
    setting(
        DISTANCE,
        "EmuCore/GS",
        "MaxAnisotropy",
        &[
            ("Non", "0"),
            ("2x", "2"),
            ("4x", "4"),
            ("8x", "8"),
            ("16x", "16"),
        ],
        ["0", "8", "16"],
    ),
];
const DUCKSTATION: &[Setting] = &[
    setting(
        RESOLUTION,
        "GPU",
        "ResolutionScale",
        SCALES,
        ["1", "5", "8"],
    ),
    setting(
        "Décors 3D stables (PGXP)",
        "GPU",
        "PGXPEnable",
        YES_NO,
        ["false", "true", "true"],
    ),
];
const PPSSPP: &[Setting] = &[
    setting(
        RESOLUTION,
        "Graphics",
        "InternalResolution",
        SCALES,
        ["1", "4", "8"],
    ),
    setting(
        DISTANCE,
        "Graphics",
        "AnisotropyLevel",
        &[
            ("Non", "0"),
            ("2x", "1"),
            ("4x", "2"),
            ("8x", "3"),
            ("16x", "4"),
        ],
        ["0", "3", "4"],
    ),
];

/// Reconnu par son programme : le joueur peut avoir changé son nom.
pub fn known(emulator: &Emulator) -> Option<&'static str> {
    let exe = session::file_name(&emulator.exe);
    let stem = exe.strip_suffix(".exe")?;
    let preset = PRESETS.iter().find(|p| p.programs.contains(&stem))?;
    Some(preset.name)
}

/// Réglages que Gamarium sait changer. Vide pour les autres émulateurs.
pub fn settings(emulator: &Emulator) -> &'static [Setting] {
    match known(emulator) {
        Some("melonDS") => MELONDS,
        Some("Azahar") => AZAHAR,
        Some("Ryujinx") => RYUJINX,
        Some("Dolphin") => DOLPHIN,
        Some("PCSX2") => PCSX2,
        Some("DuckStation") => DUCKSTATION,
        Some("PPSSPP") => PPSSPP,
        _ => &[],
    }
}

/// Fichier de réglages, cherché dans le même ordre que l'émulateur. `None` : jamais ouvert.
pub fn config(emulator: &Emulator) -> Option<PathBuf> {
    let exe = emulator.exe.parent()?;
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let (roaming, local) = (var("APPDATA")?, var("LOCALAPPDATA")?);
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let text = |key: &str, value: &str| -> Option<String> {
        user.open_subkey(key).ok()?.get_value(value).ok()
    };
    // « Documents » peut être déplacé, par exemple dans OneDrive.
    let shell = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Shell Folders";
    let documents = PathBuf::from(text(shell, "Personal")?);
    let files = match known(emulator)? {
        "melonDS" => vec![
            exe.join("portable\\melonDS.toml"),
            exe.join("melonDS.toml"),
            local.join("melonDS\\melonDS.toml"),
            roaming.join("melonDS\\melonDS.toml"),
        ],
        "Azahar" => {
            let dir = Some(exe.join("user")).filter(|dir| dir.is_dir());
            let dir = dir.unwrap_or_else(|| roaming.join("Azahar"));
            vec![dir.join("config\\qt-config.ini")]
        }
        "Ryujinx" => vec![
            exe.join("Config.json"),
            exe.join("portable\\Config.json"),
            roaming.join("Ryujinx\\Config.json"),
        ],
        "Dolphin" => {
            let key = "Software\\Dolphin Emulator";
            let dirs = if exe.join("portable.txt").exists()
                || text(key, "LocalUserConfig").is_some_and(|v| v != "0")
            {
                vec![exe.join("User")]
            } else if let Some(dir) = text(key, "UserConfigPath") {
                vec![dir.into()]
            } else {
                vec![
                    documents.join("Dolphin Emulator"),
                    roaming.join("Dolphin Emulator"),
                ]
            };
            let file = |dir: PathBuf| dir.join("Config\\GFX.ini");
            dirs.into_iter().map(file).collect()
        }
        "PCSX2" => {
            let dir = match fs::read_to_string(exe.join("portable.txt")) {
                Ok(dir) => exe.join(dir.trim()),
                Err(_) if exe.join("portable.ini").exists() => exe.into(),
                Err(_) => documents.join("PCSX2"),
            };
            vec![dir.join("inis\\PCSX2.ini")]
        }
        "DuckStation" => vec![
            exe.join("settings.ini"),
            documents.join("DuckStation\\settings.ini"),
            local.join("DuckStation\\settings.ini"),
        ],
        "PPSSPP" => {
            let dir = match fs::read_to_string(exe.join("installed.txt")) {
                Ok(text) => match text.trim_start_matches('\u{feff}').lines().next() {
                    Some(dir) if !dir.trim().is_empty() => dir.trim().into(),
                    _ => documents.join("PPSSPP"),
                },
                Err(_) => exe.join("memstick"),
            };
            [dir, documents.join("PPSSPP")]
                .map(|dir| dir.join("PSP\\SYSTEM\\ppsspp.ini"))
                .into()
        }
        _ => return None,
    };
    files.into_iter().find(|file| file.is_file())
}

/// Copie faite avant le premier changement.
const BEFORE: &str = ".avant-gamarium";
/// Copie des derniers réglages choisis un par un, faite avant de les quitter pour un profil.
const CUSTOM: &str = ".perso-gamarium";

pub fn copy(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    file.with_file_name(name)
}

/// Valeurs des réglages, dans l'ordre de `settings`. `None` : absent du fichier.
pub type Values = Vec<Option<String>>;

pub fn read(emulator: &Emulator, file: &Path) -> Result<Values, String> {
    let text = fs::read_to_string(file).map_err(|e| format!("{} : {e}", file.display()))?;
    let settings = settings(emulator).iter();
    Ok(settings
        .map(|s| Some(value(&text, s)?.to_string()))
        .collect())
}

/// Valeurs d'avant le premier changement, s'il y en a eu un.
pub fn before(emulator: &Emulator, file: &Path) -> Option<Values> {
    read(emulator, &copy(file, BEFORE)).ok()
}

/// Derniers réglages personnalisés, s'il y en a eu.
pub fn custom(emulator: &Emulator, file: &Path) -> Option<Values> {
    read(emulator, &copy(file, CUSTOM)).ok()
}

pub fn profile(emulator: &Emulator, index: usize) -> Values {
    let settings = settings(emulator).iter();
    settings.map(|s| Some(s.profiles[index].into())).collect()
}

/// Profil qui donne exactement ces valeurs. `None` : réglages personnalisés.
pub fn active(emulator: &Emulator, values: &Values) -> Option<usize> {
    (0..3).find(|&i| {
        let profile = profile(emulator, i);
        values.iter().zip(&profile).all(|pair| match pair {
            (Some(a), Some(b)) => same(a, b),
            _ => false,
        })
    })
}

/// « 2 » et « 2.0 » sont le même réglage.
pub fn same(a: &str, b: &str) -> bool {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.eq_ignore_ascii_case(b),
    }
}

/// Écrit les valeurs données. L'émulateur doit être fermé : il réécrit son fichier en quittant.
pub fn apply(emulator: &Emulator, file: &Path, values: &Values) -> Result<(), String> {
    check_closed(emulator)?;
    let error = |e: io::Error| format!("{} : {e}", file.display());
    let old = read(emulator, file)?;
    let mut text = fs::read_to_string(file).map_err(error)?;
    for (setting, value) in settings(emulator).iter().zip(values) {
        if let Some(value) = value {
            text = with_value(&text, setting, value)
                .ok_or_else(|| format!("{} : « {} » est absent.", file.display(), setting.key))?;
        }
    }
    let backup = copy(file, BEFORE);
    if !backup.exists() {
        fs::copy(file, &backup).map_err(error)?;
    }
    // Un réglage absent du fichier ne pourrait pas être remis.
    if old.iter().all(Option::is_some) && active(emulator, &old).is_none() {
        fs::copy(file, copy(file, CUSTOM)).map_err(error)?;
    }
    replace(file, &text)
}

pub fn check_closed(emulator: &Emulator) -> Result<(), String> {
    let exe = session::file_name(&emulator.exe);
    if session::running().is_none_or(|names| names.contains(&exe)) {
        return Err(format!("Ferme d'abord {}, puis recommence.", emulator.name));
    }
    Ok(())
}

/// Remplace le fichier d'un coup : une coupure ne laisse jamais un fichier à moitié écrit.
pub fn replace(file: &Path, text: &str) -> Result<(), String> {
    let error = |e: io::Error| format!("{} : {e}", file.display());
    let partial = copy(file, ".tmp");
    fs::write(&partial, text).map_err(error)?;
    fs::rename(&partial, file).map_err(error)
}

/// Place de la valeur dans `text`, sans les espaces ni la virgule du JSON.
pub fn find(text: &str, section: &str, key: &str) -> Option<std::ops::Range<usize>> {
    let mut inside = section.is_empty();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        // PPSSPP commence son fichier par une marque invisible.
        let trimmed = line.trim_start_matches('\u{feff}').trim();
        let found = if section.is_empty() {
            // Deux espaces : premier niveau du fichier de Ryujinx.
            line.strip_prefix(&format!("  \"{key}\":"))
        } else if trimmed.starts_with('[') && trimmed.ends_with(']') {
            inside = trimmed[1..trimmed.len() - 1] == *section;
            None
        } else {
            let (name, value) = line.split_once('=').unwrap_or_default();
            (inside && name.trim() == key).then_some(value)
        };
        if let Some(value) = found {
            // Valeur vide : juste après l'espace qui suit le signe égal.
            let end = match value.trim() {
                "" => line.trim_end_matches(['\r', '\n']),
                _ => line.trim_end(),
            };
            let end = start + end.len();
            let value = value.trim();
            let begin = end - value.len();
            let value = match section {
                "" => value.trim_end_matches(','),
                _ => value,
            };
            return Some(begin..begin + value.len());
        }
        start += line.len();
    }
    None
}

fn value<'a>(text: &'a str, setting: &Setting) -> Option<&'a str> {
    Some(&text[find(text, setting.section, setting.key)?])
}

fn with_value(text: &str, setting: &Setting, value: &str) -> Option<String> {
    put(text, setting.section, setting.key, value)
}

/// Change une valeur et rien d'autre. `None` : réglage absent d'un fichier JSON.
pub fn put(text: &str, section: &str, key: &str, value: &str) -> Option<String> {
    let mut text = text.to_string();
    if let Some(range) = find(&text, section, key) {
        text.replace_range(range, value);
        // Azahar ignore la valeur tant que cette marque est vraie.
        if let Some(range) = find(&text, section, &format!("{key}\\default")) {
            text.replace_range(range, "false");
        }
        return Some(text);
    }
    (!section.is_empty()).then(|| insert(&text, section, key, value))
}

/// Ajoute une ligne au début de la section, créée si elle manque.
pub fn insert(text: &str, section: &str, key: &str, value: &str) -> String {
    let mut text = text.to_string();
    let header = format!("[{section}]");
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        end += line.len();
        if line.trim_start_matches('\u{feff}').trim() == header && line.ends_with('\n') {
            text.insert_str(end, &format!("{key} = {value}\n"));
            return text;
        }
    }
    format!("{}\n\n{header}\n{key} = {value}\n", text.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::test_dir;

    fn emulator(exe: PathBuf) -> Emulator {
        Emulator {
            name: "Mon émulateur".into(),
            exe,
            ..Default::default()
        }
    }

    #[test]
    fn every_profile_value_is_a_choice() {
        for preset in &PRESETS {
            let emulator = emulator(format!("{}.exe", preset.programs[0]).into());
            for s in settings(&emulator) {
                for value in s.profiles {
                    let known = s.choices.iter().any(|(_, v)| *v == value);
                    assert!(known, "{} {} {value}", preset.name, s.key);
                }
            }
        }
    }

    #[test]
    fn changes_only_the_value() {
        let ini = "[Core]\r\nresolution_factor=9\r\n[Renderer]\r\nresolution_factor\\default=true\r\nresolution_factor=1\r\n";
        let s = &AZAHAR[0];
        assert_eq!(value(ini, s), Some("1"));
        assert_eq!(
            with_value(ini, s, "4").unwrap(),
            "[Core]\r\nresolution_factor=9\r\n[Renderer]\r\nresolution_factor\\default=false\r\nresolution_factor=4\r\n"
        );
        let toml = "[3D]\nRenderer = 0\n\n[3D.GL]\nScaleFactor = 1";
        assert_eq!(
            with_value(toml, &MELONDS[1], "8").unwrap(),
            "[3D]\nRenderer = 0\n\n[3D.GL]\nScaleFactor = 8"
        );
        let json = "{\n  \"a\": {\n    \"res_scale\": 9\n  },\n  \"res_scale\": 1,\n  \"anti_aliasing\": \"None\"\n}";
        let changed = with_value(json, &RYUJINX[0], "3").unwrap();
        let changed = with_value(&changed, &RYUJINX[1], "\"Fxaa\"").unwrap();
        assert_eq!(
            changed,
            "{\n  \"a\": {\n    \"res_scale\": 9\n  },\n  \"res_scale\": 3,\n  \"anti_aliasing\": \"Fxaa\"\n}"
        );
    }

    #[test]
    fn missing_key_is_added_to_its_section() {
        let s = &PCSX2[0];
        let added = "[A]\nx = 1\n[EmuCore/GS]\nupscale_multiplier = 3\ny = 2\n";
        let text = "[A]\nx = 1\n[EmuCore/GS]\ny = 2\n";
        assert_eq!(with_value(text, s, "3").unwrap(), added);
        let text = with_value("[A]\nx = 1\n", s, "3").unwrap();
        assert_eq!(value(&text, s), Some("3"));
        assert!(with_value("{\n}", &RYUJINX[0], "3").is_none());
    }

    #[test]
    fn profile_then_back() {
        let dir = test_dir("reglages");
        let emulator = emulator(dir.join("melonDS.exe"));
        let file = dir.join("melonDS.toml");
        let original = "[3D]\nRenderer = 2\n[3D.GL]\nScaleFactor = 10\n";
        fs::write(&file, original).unwrap();
        assert_eq!(config(&emulator).as_ref(), Some(&file));
        assert!(before(&emulator, &file).is_none());
        for index in [0, 2] {
            apply(&emulator, &file, &profile(&emulator, index)).unwrap();
            assert_eq!(read(&emulator, &file).unwrap(), profile(&emulator, index));
        }
        // Passer d'un profil à l'autre garde les réglages personnalisés.
        let mine = custom(&emulator, &file).unwrap();
        assert_eq!(active(&emulator, &mine), None);
        assert_eq!(mine, before(&emulator, &file).unwrap());
        assert_eq!(active(&emulator, &profile(&emulator, 2)), Some(2));
        let before = before(&emulator, &file).unwrap();
        apply(&emulator, &file, &before).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
    }
}

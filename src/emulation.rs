use crate::library::{Emulator, Found, Launch, Scan};
use crate::rom_icon;
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

/// Émulateur connu, proposé avec ses réglages.
pub struct Preset {
    pub name: &'static str,
    pub console: &'static str,
    /// Noms possibles du programme, en minuscules et sans « .exe ».
    pub programs: &'static [&'static str],
    pub args: &'static str,
    pub extensions: &'static str,
    /// Page de téléchargement officielle. Jamais de lien vers des jeux ou des clés.
    pub site: Option<&'static str>,
    /// Icône officielle (PNG), affichée tant que le programme n'est pas trouvé. Vide : aucune.
    pub icon: &'static [u8],
}

impl Preset {
    /// Réglages de départ, sans programme ni dossier de jeux.
    pub fn emulator(&self) -> Emulator {
        Emulator {
            name: self.name.into(),
            args: self.args.into(),
            extensions: self.extensions.into(),
            ..Default::default()
        }
    }
}

const fn preset(
    name: &'static str,
    console: &'static str,
    programs: &'static [&'static str],
    args: &'static str,
    extensions: &'static str,
    site: Option<&'static str>,
    icon: &'static [u8],
) -> Preset {
    Preset {
        name,
        console,
        programs,
        args,
        extensions,
        site,
        icon,
    }
}

pub static PRESETS: [Preset; 12] = [
    preset(
        "melonDS",
        "DS",
        &["melonds"],
        "-f \"{ImagePath}\"",
        "nds, dsi, srl",
        Some("https://melonds.kuribo64.net/downloads.php"),
        include_bytes!("../assets/emulators/melonds.png"),
    ),
    preset(
        "Azahar",
        "3DS, remplace Citra",
        &["azahar"],
        "-f \"{ImagePath}\"",
        "3ds, cci, cxi, 3dsx, zcci, zcxi",
        Some("https://azahar-emu.org/pages/download/"),
        include_bytes!("../assets/emulators/azahar.png"),
    ),
    // Pas de lien : Nintendo a fait retirer ses dépôts (DMCA, 2026).
    preset(
        "Ryujinx",
        "Switch",
        &["ryujinx"],
        "\"{ImagePath}\"",
        "nsp, xci",
        None,
        include_bytes!("../assets/emulators/ryujinx.png"),
    ),
    preset(
        "mGBA",
        "Game Boy, GBA",
        &["mgba"],
        "-f \"{ImagePath}\"",
        "gba, gb, gbc",
        Some("https://mgba.io/downloads.html"),
        include_bytes!("../assets/emulators/mgba.png"),
    ),
    preset(
        "Dolphin",
        "GameCube, Wii",
        &["dolphin"],
        "-C Dolphin.Display.Fullscreen=True -b -e \"{ImagePath}\"",
        "iso, rvz, gcz, wbfs, ciso, wia, gcm",
        Some("https://dolphin-emu.org/download/"),
        include_bytes!("../assets/emulators/dolphin.png"),
    ),
    preset(
        "Cemu",
        "Wii U",
        &["cemu"],
        "-f -g \"{ImagePath}\"",
        "wua, wud, wux",
        Some("https://cemu.info/"),
        include_bytes!("../assets/emulators/cemu.png"),
    ),
    preset(
        "RMG",
        "Nintendo 64",
        &["rmg"],
        "-f -n -q \"{ImagePath}\"",
        "z64, n64, v64",
        Some("https://github.com/Rosalie241/RMG/releases"),
        include_bytes!("../assets/emulators/rmg.png"),
    ),
    preset(
        "Snes9x",
        "Super Nintendo",
        &["snes9x-x64", "snes9x"],
        "-fullscreen \"{ImagePath}\"",
        "sfc, smc",
        Some("https://github.com/snes9xgit/snes9x/releases"),
        include_bytes!("../assets/emulators/snes9x.png"),
    ),
    preset(
        "Mesen",
        "NES",
        &["mesen"],
        "--fullscreen \"{ImagePath}\"",
        "nes",
        Some("https://www.mesen.ca/"),
        include_bytes!("../assets/emulators/mesen.png"),
    ),
    preset(
        "DuckStation",
        "PS1",
        &[
            "duckstation-qt-x64-releaseltcg",
            "duckstation-qt-x64-releaseltcg-sse2",
        ],
        "-batch -fullscreen -- \"{ImagePath}\"",
        "cue, chd, iso, pbp, m3u",
        Some("https://www.duckstation.org/"),
        // Sa licence ne permet pas de redistribuer son icône : celle du programme installé sert.
        &[],
    ),
    preset(
        "PCSX2",
        "PS2",
        &["pcsx2-qt"],
        "-batch -fullscreen -- \"{ImagePath}\"",
        "iso, chd, cso, zso",
        Some("https://pcsx2.net/downloads/"),
        include_bytes!("../assets/emulators/pcsx2.png"),
    ),
    preset(
        "PPSSPP",
        "PSP",
        &["ppssppwindows64", "ppssppwindows"],
        "--fullscreen --pause-menu-exit \"{ImagePath}\"",
        "iso, cso, chd, pbp",
        Some("https://www.ppsspp.org/download/"),
        include_bytes!("../assets/emulators/ppsspp.png"),
    ),
];

/// Émulateurs connus déjà présents sur ce PC, avec leur programme.
pub fn detect() -> Vec<(&'static Preset, PathBuf)> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    // shortcut: profondeur limitée, un émulateur rangé plus loin se choisit à la main.
    let drives = ('C'..='Z').map(|c| (PathBuf::from(format!("{c}:\\")), 3));
    let folders = [("LOCALAPPDATA", 3), ("APPDATA", 3), ("USERPROFILE", 4)];
    let roots = drives.chain(
        folders
            .iter()
            .filter_map(|(v, depth)| Some((var(v)?, *depth))),
    );
    find(roots)
}

/// Le premier programme trouvé gagne. Un dossier illisible est ignoré.
fn find(roots: impl Iterator<Item = (PathBuf, usize)>) -> Vec<(&'static Preset, PathBuf)> {
    const SKIPPED: [&str; 8] = [
        "windows",
        "users",
        "programdata",
        "appdata",
        "temp",
        "packages",
        "node_modules",
        "steamapps",
    ];
    let mut found: Vec<Option<PathBuf>> = vec![None; PRESETS.len()];
    let mut dirs: VecDeque<_> = VecDeque::new();
    for root in roots {
        dirs.push_back(root);
        while let Some((dir, depth)) = dirs.pop_front() {
            for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    if depth > 0
                        && !name.starts_with(['.', '$'])
                        && !SKIPPED.contains(&name.as_str())
                    {
                        dirs.push_back((entry.path(), depth - 1));
                    }
                } else if let Some(stem) = name.strip_suffix(".exe")
                    && let Some(i) = PRESETS.iter().position(|p| p.programs.contains(&stem))
                {
                    found[i].get_or_insert_with(|| entry.path());
                }
            }
        }
    }
    PRESETS
        .iter()
        .zip(found)
        .filter_map(|(preset, exe)| Some((preset, exe?)))
        .collect()
}

pub fn scan(emulator: &Emulator) -> Scan {
    let mut scan = Scan {
        source: emulator.name.clone(),
        games: Vec::new(),
        owned: Vec::new(),
        errors: Vec::new(),
    };
    if !emulator.exe.is_file() {
        scan.errors.push(format!(
            "émulateur introuvable : {}",
            emulator.exe.display()
        ));
    }
    match roms(emulator) {
        Ok(roms) => scan.games = roms.iter().map(|rom| game(emulator, rom)).collect(),
        Err(e) => scan.errors.push(e),
    }
    scan
}

fn game(emulator: &Emulator, rom: &Path) -> Found {
    let path = rom.to_string_lossy();
    Found {
        id: format!("rom:{}", path.to_lowercase()),
        name: title(&rom.file_stem().unwrap_or_default().to_string_lossy()),
        install_dir: rom.parent().unwrap_or(rom).into(),
        launch: Launch::Exe {
            path: emulator.exe.clone(),
            args: emulator.args.replace("{ImagePath}", &path),
            dir: emulator.exe.parent().unwrap_or(rom).into(),
        },
        cover: None,
        hero: None,
        icon: rom_icon::read(rom).map(|_| rom.into()),
        playtime: None,
        store_played: None,
    }
}

fn roms(emulator: &Emulator) -> Result<Vec<PathBuf>, String> {
    roms_and_addons(emulator).map(|(roms, _)| roms)
}

/// Les jeux, puis les mises à jour et extensions Switch.
pub fn roms_and_addons(emulator: &Emulator) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    roms_in(&emulator.roms_dir, &extensions(emulator), true)
}

pub fn extensions(emulator: &Emulator) -> HashSet<String> {
    emulator
        .extensions
        .split([',', ';', ' '])
        .map(|e| e.trim_start_matches('.').to_lowercase())
        .filter(|e| !e.is_empty())
        .collect()
}

/// `deep` : cherche aussi dans les sous-dossiers.
pub fn roms_in(
    dir: &Path,
    extensions: &HashSet<String>,
    deep: bool,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let (mut found, mut addons) = (Vec::new(), Vec::new());
    let mut cited = HashSet::new();
    let top = dir;
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let error = |e: std::io::Error| format!("{} : {e}", dir.display());
        let entries = match fs::read_dir(&dir) {
            // Dossier protégé par Windows, comme « System Volume Information ».
            Err(e) if dir != top && e.kind() == std::io::ErrorKind::PermissionDenied => continue,
            entries => entries.map_err(error)?,
        };
        for entry in entries {
            let entry = entry.map_err(error)?;
            let path = entry.path();
            if entry.file_type().map_err(error)?.is_dir() {
                if deep {
                    dirs.push(path);
                }
                continue;
            }
            let ext = path
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase();
            if !extensions.contains(&ext) {
                continue;
            }
            if is_switch_addon(&path) {
                addons.push(path);
                continue;
            }
            for name in parts(&path).map_err(error)? {
                cited.insert(dir.join(name).to_string_lossy().to_lowercase());
            }
            found.push(path);
        }
    }
    // Les pistes d'un .cue et les disques d'un .m3u ne sont pas des jeux à part.
    found.retain(|p| !cited.contains(&p.to_string_lossy().to_lowercase()));
    found.sort();
    Ok((found, addons))
}

/// Fichiers cités par un .cue, un .gdi ou un .m3u.
pub fn parts(path: &Path) -> std::io::Result<Vec<String>> {
    let ext = path.extension().unwrap_or_default().to_string_lossy();
    let ext = ext.to_lowercase();
    if !["cue", "gdi", "m3u"].contains(&ext.as_str()) {
        return Ok(Vec::new());
    }
    let text = fs::read(path)?;
    Ok(referenced(&String::from_utf8_lossy(&text), &ext))
}

/// Mise à jour ou extension Switch, qui ne se lance pas seule. L'identifiant entre crochets d'un
/// jeu finit par 000, celui d'une mise à jour par 800.
// shortcut: lu dans le nom du fichier ; lire le contenu du .nsp si des fichiers sans identifiant gênent.
pub fn is_switch_addon(path: &Path) -> bool {
    let switch = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("nsp") || e.eq_ignore_ascii_case("xci"));
    switch && switch_id(path).is_some_and(|id| !id.ends_with("000"))
}

/// Identifiant Switch écrit entre crochets dans le nom du fichier.
pub fn switch_id(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy();
    let mut tags = name.split('[').filter_map(|part| part.split(']').next());
    let id = tags
        .find(|t| t.len() == 16 && t.starts_with("01") && t.bytes().all(|b| b.is_ascii_hexdigit()));
    id.map(String::from)
}

fn referenced(text: &str, ext: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .flat_map(|line| match (ext, line.split('"').nth(1)) {
            ("m3u", _) => vec![line],
            (_, Some(quoted)) => vec![quoted],
            _ => line.split_whitespace().collect(),
        })
        .filter(|name| !name.is_empty())
        .map(|name| name.replace('/', "\\"))
        .collect()
}

/// "Jeu_X (Europe) [!]" devient "Jeu X". Le numéro de disque est gardé.
pub fn title(stem: &str) -> String {
    let mut out = String::new();
    let mut rest = stem;
    while let Some(start) = rest.find(['(', '[']) {
        let close = if rest[start..].starts_with('(') {
            ')'
        } else {
            ']'
        };
        let Some(len) = rest[start..].find(close) else {
            break;
        };
        out.push_str(&rest[..start]);
        let group = &rest[start..=start + len];
        let lower = group.to_lowercase();
        if lower.starts_with("(disc") || lower.starts_with("(disk") {
            out.push_str(group);
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    let clean = out
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() { stem.into() } else { clean }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::test_dir;

    #[test]
    fn titles() {
        assert_eq!(title("Super_Jeu (Europe) (En,Fr) [!]"), "Super Jeu");
        assert_eq!(title("Final (USA) (Disc 2)"), "Final (Disc 2)");
        assert_eq!(title("Été (cassé"), "Été (cassé");
        assert_eq!(title("[BIOS]"), "[BIOS]");
    }

    #[test]
    fn switch_addons() {
        let addon = |name: &str| is_switch_addon(Path::new(name));
        assert!(addon("[Site]_Jeu_[01001F5010DFA800][v262144].nsp"));
        assert!(addon("rom:c:\\jeux\\jeu [01001f5010dfb001].nsp"));
        assert!(!addon("[Site]_Jeu_[01001F5010DFA000][v0][Base](eShop).nsp"));
        assert!(!addon("Jeu.nsp"));
        assert!(!addon("Jeu [01001F5010DFA800].iso"));
    }

    #[test]
    fn find_known_programs() {
        let dir = test_dir("detect");
        for (sub, name) in [
            ("a", "azahar-room.exe"),
            ("a", "azahar-installer.exe"),
            ("a/b", "MelonDS.exe"),
            ("temp", "mGBA.exe"),
            ("a/b/c", "Cemu.exe"),
        ] {
            fs::create_dir_all(dir.join(sub)).unwrap();
            fs::write(dir.join(sub).join(name), "").unwrap();
        }
        let found = find([(dir.clone(), 2)].into_iter());
        let names: Vec<_> = found.iter().map(|(p, _)| p.name).collect();
        assert_eq!(names, ["melonDS"]);
        assert!(found[0].1.is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    /// Parcourt le vrai PC : `cargo test --release -- --ignored detect_here --nocapture`.
    #[test]
    #[ignore]
    fn detect_here() {
        let start = std::time::Instant::now();
        for (preset, exe) in detect() {
            println!("{} : {}", preset.name, exe.display());
        }
        println!("{:?}", start.elapsed());
    }

    #[test]
    fn scan_hides_tracks_and_discs() {
        let dir = test_dir("roms");
        fs::create_dir(dir.join("sub")).unwrap();
        for (name, text) in [
            ("Solo.ISO", ""),
            ("notes.txt", ""),
            ("Mon Jeu.bin", ""),
            (
                "Mon Jeu.cue",
                "FILE \"Mon Jeu.bin\" BINARY\n  TRACK 01 MODE2/2352",
            ),
            ("sub/Saga (Disc 1).iso", ""),
            ("sub/Saga (Disc 2).iso", ""),
            ("sub/Saga.m3u", "Saga (Disc 1).iso\r\nSaga (Disc 2).iso\r\n"),
        ] {
            fs::write(dir.join(name), text).unwrap();
        }
        let emulator = Emulator {
            name: "Émulateur".into(),
            exe: dir.join("notes.txt"),
            args: "-f \"{ImagePath}\"".into(),
            roms_dir: dir.clone(),
            extensions: ".iso, cue bin;m3u".into(),
        };
        let result = scan(&emulator);
        assert!(result.errors.is_empty());
        let names: Vec<_> = result.games.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Mon Jeu", "Solo", "Saga"]);
        let solo = dir.join("Solo.ISO");
        assert!(
            matches!(&result.games[1].launch, Launch::Exe { args, .. } if *args == format!("-f \"{}\"", solo.display()))
        );

        let missing = Emulator {
            roms_dir: dir.join("absent"),
            ..emulator
        };
        assert_eq!(scan(&missing).errors.len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}

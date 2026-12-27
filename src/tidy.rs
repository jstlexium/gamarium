use crate::emulation::{self, PRESETS};
use crate::library::Emulator;
use crate::session;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const UPDATES: &str = "Mises à jour";

/// Rangement d'un émulateur : un dossier par jeu, dans le dossier de sa console.
#[derive(Clone)]
pub struct Plan {
    pub emulator: Emulator,
    pub target: PathBuf,
    /// Fichiers à déplacer : ancien et nouveau chemin.
    pub moves: Vec<(PathBuf, PathBuf)>,
    /// Ce que l'utilisateur doit savoir avant d'accepter.
    pub notes: Vec<String>,
    /// Fichiers que l'utilisateur doit ranger lui-même.
    pub left: Vec<String>,
    /// Réglages de melonDS à changer pour que la sauvegarde suive le jeu.
    melonds: Option<PathBuf>,
}

pub fn default_root() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").unwrap_or_default();
    Path::new(&home).join("Documents").join("Jeux Gamarium")
}

/// `<racine>\DS` pour melonDS. Un émulateur inconnu donne son nom au dossier.
pub fn console_dir(root: &Path, emulator: &str) -> PathBuf {
    let preset = PRESETS.iter().find(|p| p.name == emulator);
    let console = preset.and_then(|p| p.console.split(", remplace").next());
    root.join(clean(console.unwrap_or(emulator)))
}

/// Nom de dossier accepté par Windows.
fn clean(name: &str) -> String {
    let name = name.replace(|c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c), " ");
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    match name.trim_end_matches(['.', ' ']) {
        "" => "Jeu".into(),
        name => name.into(),
    }
}

fn lower(path: &Path) -> String {
    let path = path.to_string_lossy().replace('/', "\\").to_lowercase();
    path.trim_end_matches('\\').into()
}

fn stem(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default();
    stem.to_string_lossy().to_lowercase()
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|e| e.path()).filter(|p| p.is_file()).collect()
}

/// Prépare le rangement sans rien toucher. `name` donne le nom affiché d'un jeu. Les jeux déposés
/// directement dans `root` sont pris si leur type de fichier ne va qu'à cet émulateur parmi `all`.
pub fn plan(
    emulator: &Emulator,
    all: &[Emulator],
    root: &Path,
    name: impl Fn(&Path) -> String,
) -> Result<Plan, String> {
    let mut target = console_dir(root, &emulator.name);
    if lower(&target) == lower(&emulator.roms_dir) {
        // Même dossier pour Windows : garder ses majuscules, les chemins sont comparés plus bas.
        target = emulator.roms_dir.clone();
    }
    let (mut roms, mut addons) = emulation::roms_and_addons(emulator)?;
    let mut left = Vec::new();
    // Dossier partagé : rien ne dit de quelle console est un « .iso ». Le dossier le plus précis gagne.
    let mine = PathBuf::from(lower(&emulator.roms_dir));
    let sharing = all.iter().filter(|e| e.name != emulator.name);
    let sharing: Vec<_> = sharing
        .map(|e| (PathBuf::from(lower(&e.roms_dir)), emulation::extensions(e)))
        .filter(|(dir, _)| dir.starts_with(&mine))
        .collect();
    let ext = |p: &Path| {
        p.extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    };
    let unclear = |p: &Path| {
        let path = PathBuf::from(lower(p));
        let mut sharing = sharing.iter();
        sharing.any(|(dir, types)| types.contains(&ext(p)) && path.starts_with(dir))
    };
    let both = |p: &Path| {
        sharing
            .iter()
            .any(|(dir, types)| *dir == mine && types.contains(&ext(p)))
    };
    left.extend(roms.iter().filter(|p| both(p)).map(|p| {
        format!(
            "{} : plusieurs consoles possibles, mets-le dans le dossier de la bonne.",
            p.file_name().unwrap_or_default().display()
        )
    }));
    roms.retain(|p| !unclear(p));
    addons.retain(|p| !unclear(p));
    let others = all.iter().filter(|e| e.name != emulator.name);
    let others: HashSet<String> = others.flat_map(emulation::extensions).collect();
    if root.is_dir() && !root.starts_with(&emulator.roms_dir) {
        let (shared, own) = emulation::extensions(emulator)
            .into_iter()
            .partition(|e| others.contains(e));
        let (loose, loose_addons) = emulation::roms_in(root, &own, false)?;
        roms.extend(loose);
        addons.extend(loose_addons);
        for path in emulation::roms_in(root, &shared, false)?.0 {
            left.push(format!(
                "{} : plusieurs consoles possibles, mets-le dans le dossier de la bonne.",
                path.file_name().unwrap_or_default().display()
            ));
        }
    }
    let known: HashSet<String> = roms.iter().chain(&addons).map(|p| lower(p)).collect();
    // Jeu du même nom sur une autre console, dans le même dossier : à qui est la sauvegarde ?
    let rival = |p: &PathBuf| {
        let ext = p.extension().unwrap_or_default().to_string_lossy();
        others.contains(&ext.to_lowercase()) && !known.contains(&lower(p))
    };
    let home = |rom: &Path| match rom.parent() {
        // Déjà dans son dossier : il y reste, même renommé depuis.
        Some(dir) if dir != target && dir.starts_with(&target) => dir.to_path_buf(),
        _ => target.join(clean(&name(rom))),
    };

    // melonDS peut garder ses sauvegardes dans un dossier fixe : il ne les trouverait plus ailleurs.
    let config = melonds_config(emulator);
    let fixed = |key: &str| {
        let dir = config.as_ref()?.1[key].as_str()?;
        (!dir.is_empty()).then(|| PathBuf::from(dir.replace('/', "\\")))
    };
    let (saves, states) = (fixed("SaveFilePath"), fixed("SavestatePath"));
    let mut kept: Vec<String> = [&saves, &states]
        .into_iter()
        .flatten()
        .map(|d| lower(d))
        .collect();
    let mut notes = Vec::new();
    let mut melonds = None;
    let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let (Some(dir), Some((file, _))) = (&saves, &config) {
        let saves: Vec<PathBuf> = files(dir)
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sav")))
            .collect();
        let shared = files(dir).into_iter().filter(rival);
        let shared: HashSet<String> = shared.map(|p| stem(&p)).collect();
        let rom_of = |save: &PathBuf| {
            let mut roms = roms.iter().filter(|r| !shared.contains(&stem(r)));
            roms.find(|r| stem(r) == stem(save))
        };
        let all: Option<Vec<_>> = saves
            .iter()
            .map(|s| Some((s.clone(), home(rom_of(s)?))))
            .collect();
        if !dir.is_dir() {
            // Disque débranché : vider le réglage ferait perdre ces sauvegardes de vue.
            notes.push(format!(
                "Les sauvegardes ne bougent pas : {} est introuvable.",
                dir.display()
            ));
        } else if let Some(all) = all {
            moves.extend(all);
            melonds = Some(file.clone());
            kept.retain(|k| *k != lower(dir) || states.as_ref().is_some_and(|s| lower(s) == *k));
            notes
                .push("melonDS sera réglé pour garder chaque sauvegarde à côté de son jeu.".into());
        } else {
            notes.push(format!(
                "Les sauvegardes restent dans {} : elles servent aussi à d'autres jeux.",
                dir.display()
            ));
        }
    }

    for rom in &roms {
        let mut family = Vec::new();
        collect(rom, &mut family)?;
        for part in family.clone() {
            let prefix = format!("{}.", stem(&part));
            // shortcut: une sauvegarde n'est reconnue qu'à côté du jeu, avec le même nom ; ailleurs
            // (cartes mémoire, réglage propre à l'émulateur), elle reste où l'émulateur la cherche.
            let beside = files(part.parent().unwrap_or(rom)).into_iter().filter(|p| {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                let name = name.to_lowercase();
                // « Jeu.fr.sav » est à « Jeu.fr.nds », pas à « Jeu.nds ».
                let closer = roms.iter().map(|r| format!("{}.", stem(r)));
                let mut closer = closer.filter(|c| c.len() > prefix.len());
                name.starts_with(&prefix)
                    && !closer.any(|c| name.starts_with(&c))
                    && !known.contains(&lower(p))
                    && !kept.contains(&lower(p.parent().unwrap_or(p)))
            });
            let (rivals, saves): (Vec<_>, Vec<_>) = beside.partition(rival);
            if rivals.is_empty() {
                family.extend(saves);
                continue;
            }
            left.extend(saves.iter().map(|p| {
                format!(
                    "{} : deux consoles ont un jeu de ce nom, mets-le à côté du bon.",
                    p.file_name().unwrap_or_default().display()
                )
            }));
        }
        let home = home(rom);
        moves.extend(family.into_iter().map(|p| (p, home.clone())));
    }

    // Les autres émulateurs connus ont leur propre dossier de sauvegardes.
    let beside = ["melonDS", "mGBA"].contains(&emulator.name.as_str());
    if !beside && PRESETS.iter().any(|p| p.name == emulator.name) {
        notes.push(format!(
            "Sauvegardes : {} les garde dans son propre dossier, elles ne bougent pas.",
            emulator.name
        ));
    }

    let mut addon_moved = false;
    for addon in &addons {
        // Les 12 premiers caractères de l'identifiant sont ceux du jeu.
        let family = |p: &Path| emulation::switch_id(p).map(|id| id[..12].to_uppercase());
        let Some(rom) = roms
            .iter()
            .find(|r| family(r).is_some() && family(r) == family(addon))
        else {
            left.push(format!(
                "{} : jeu introuvable, laissé en place.",
                addon.display()
            ));
            continue;
        };
        let dir = home(rom).join(UPDATES);
        addon_moved |= addon.parent() != Some(&dir);
        moves.push((addon.clone(), dir));
    }
    if addon_moved {
        notes.push(format!(
            "Mises à jour Switch : à choisir de nouveau dans {}.",
            emulator.name
        ));
    }

    let mut sources = HashSet::new();
    let mut taken = HashSet::new();
    let mut result = Vec::new();
    for (from, dir) in moves {
        if !sources.insert(lower(&from)) {
            continue;
        }
        let to = dir.join(from.file_name().unwrap_or_default());
        let same = lower(&from) == lower(&to);
        if !taken.insert(lower(&to)) || !same && to.exists() {
            return Err(format!(
                "deux fichiers veulent la même place : {}",
                to.display()
            ));
        }
        if !same {
            result.push((from, to));
        }
    }
    Ok(Plan {
        emulator: emulator.clone(),
        target,
        moves: result,
        notes,
        left,
        melonds,
    })
}

/// Le jeu et, pour un .cue ou un .m3u, les fichiers qu'il cite.
fn collect(rom: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if out.iter().any(|p| p == rom) {
        return Ok(());
    }
    out.push(rom.into());
    for name in emulation::parts(rom).map_err(|e| format!("{} : {e}", rom.display()))? {
        let part = rom.with_file_name(&name);
        if name.contains('\\') && part.exists() {
            return Err(format!(
                "{} est réparti dans plusieurs dossiers",
                rom.display()
            ));
        }
        if part.is_file() {
            collect(&part, out)?;
        }
    }
    Ok(())
}

/// Réglages de melonDS : à côté du programme, sinon dans AppData.
fn melonds_config(emulator: &Emulator) -> Option<(PathBuf, toml::Value)> {
    if emulator.name != "melonDS" {
        return None;
    }
    let appdata = PathBuf::from(std::env::var_os("APPDATA")?).join("melonDS");
    let file = [emulator.exe.parent()?, &appdata]
        .map(|dir| dir.join("melonDS.toml"))
        .into_iter()
        .find(|f| f.is_file())?;
    let text = fs::read_to_string(&file).ok()?;
    let config: toml::Table = text.parse().ok()?;
    let instance = config.get("Instance0")?.clone();
    let has_keys = ["SaveFilePath", "SavestatePath"]
        .iter()
        .all(|k| instance.get(k).is_some());
    has_keys.then_some((file, instance))
}

/// Vide `SaveFilePath` : melonDS garde alors la sauvegarde à côté du jeu. Copie de l'ancien fichier
/// dans `melonDS.toml.avant-gamarium`, sauf si `tuning` y a déjà gardé l'original.
fn reset_melonds(file: &Path) -> io::Result<()> {
    let text = fs::read_to_string(file)?;
    let mut inside = false;
    let lines: Vec<&str> = text
        .lines()
        .map(|line| {
            if line.starts_with('[') {
                inside = line.trim() == "[Instance0]";
            }
            let key = line.split('=').next().unwrap_or_default().trim();
            if inside && key == "SaveFilePath" {
                "SaveFilePath = \"\""
            } else {
                line
            }
        })
        .collect();
    let before = file.with_file_name("melonDS.toml.avant-gamarium");
    if !before.exists() {
        fs::copy(file, before)?;
    }
    let partial = file.with_extension("toml.tmp");
    fs::write(&partial, lines.join("\n") + "\n")?;
    fs::rename(partial, file)
}

/// Déplace tout, ou remet tout en place à la première erreur.
pub fn run(plan: &Plan) -> Result<(), String> {
    let exe = session::file_name(&plan.emulator.exe);
    if session::running().is_none_or(|names| names.contains(&exe)) {
        return Err("ferme d'abord l'émulateur, puis recommence.".into());
    }
    let mut done = Vec::new();
    let result = plan
        .moves
        .iter()
        .try_for_each(|(from, to)| {
            shift(from, to).map_err(|e| format!("{} : {e}", from.display()))?;
            done.push((from, to));
            Ok(())
        })
        .and_then(|()| match &plan.melonds {
            Some(file) => reset_melonds(file).map_err(|e| format!("{} : {e}", file.display())),
            None => Ok(()),
        });
    let root = plan.target.parent().unwrap_or(&plan.target);
    if let Err(mut error) = result {
        for (from, to) in done.into_iter().rev() {
            if let Err(e) = shift(to, from) {
                error += &format!("\n{} n'a pas pu être remis en place : {e}", to.display());
            }
            prune(to, root);
        }
        return Err(error);
    }
    for (from, _) in &plan.moves {
        prune(from, &plan.emulator.roms_dir);
    }
    // Journal pour retrouver l'ancien emplacement. Le rangement est déjà fait : échec sans gravité.
    if let Ok(mut log) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("rangement.txt"))
    {
        for (from, to) in &plan.moves {
            let _ = writeln!(log, "{}  ->  {}", from.display(), to.display());
        }
    }
    fs::create_dir_all(&plan.target).map_err(|e| format!("{} : {e}", plan.target.display()))
}

/// Déplace un fichier, même vers un autre disque. N'écrase jamais rien.
fn shift(from: &Path, to: &Path) -> io::Result<()> {
    if to.exists() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::create_dir_all(to.parent().unwrap_or(to))?;
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    // L'original n'est supprimé qu'une fois la copie complète.
    let copied = fs::copy(from, to).and_then(|size| {
        if size != fs::metadata(from)?.len() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        fs::remove_file(from)
    });
    copied.inspect_err(|_| {
        if from.is_file() {
            let _ = fs::remove_file(to);
        }
    })
}

/// Retire les dossiers devenus vides, sans jamais retirer `stop`.
fn prune(file: &Path, stop: &Path) {
    let dirs = file.ancestors().skip(1);
    for dir in dirs.take_while(|d| *d != stop && d.starts_with(stop)) {
        // `remove_dir` refuse un dossier qui contient quelque chose.
        if fs::remove_dir(dir).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::test_dir;

    fn setup(test: &str, name: &str, extensions: &str, names: &[&str]) -> (PathBuf, Emulator) {
        let dir = test_dir(test);
        for file in names {
            let path = dir.join("vieux").join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file).unwrap();
        }
        let emulator = Emulator {
            name: name.into(),
            exe: dir.join("emu").join("absent-gamarium.exe"),
            roms_dir: dir.join("vieux"),
            extensions: extensions.into(),
            ..Default::default()
        };
        (dir, emulator)
    }

    fn title(path: &Path) -> String {
        emulation::title(&path.file_stem().unwrap().to_string_lossy())
    }

    fn config(dir: &Path, saves: &str) -> PathBuf {
        let file = dir.join("emu").join("melonDS.toml");
        fs::create_dir_all(dir.join("emu")).unwrap();
        let saves = dir
            .join("vieux")
            .join(saves)
            .display()
            .to_string()
            .replace('\\', "/");
        let text = format!(
            "A = 1\n[Instance0]\nSaveFilePath = \"{saves}\"\nSavestatePath = \"\"\n[B]\nSaveFilePath = \"x\"\n"
        );
        fs::write(&file, text).unwrap();
        file
    }

    #[test]
    fn melonds_save_follows_its_game() {
        let files = [
            "noir/Noir (France).nds",
            "noir/Noir (France).ml1",
            "noir/save/Noir (France).sav",
            "noir/notes.txt",
        ];
        let (dir, emulator) = setup("range-ds", "melonDS", "nds", &files);
        let file = config(&dir, "noir/save");
        let root = dir.join("neuf");
        let plan = plan(&emulator, &[], &root, |_| "Noir: Nuzlocke".into()).unwrap();
        run(&plan).unwrap();
        let game = root.join("DS").join("Noir Nuzlocke");
        for name in ["nds", "ml1", "sav"] {
            assert!(
                game.join(format!("Noir (France).{name}")).is_file(),
                "{name}"
            );
        }
        assert_eq!(
            fs::read(game.join("Noir (France).sav")).unwrap(),
            files[2].as_bytes()
        );
        // Un fichier inconnu reste, le dossier vidé disparaît.
        assert!(
            dir.join("vieux/noir/notes.txt").is_file() && !dir.join("vieux/noir/save").exists()
        );
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("[Instance0]\nSaveFilePath = \"\"\n")
                && text.contains("SaveFilePath = \"x\"")
        );
        assert!(dir.join("emu/melonDS.toml.avant-gamarium").is_file());

        // Une deuxième fois : rien à faire.
        let moved = Emulator {
            roms_dir: plan.target,
            ..emulator
        };
        assert!(
            super::plan(&moved, &[], &root, title)
                .unwrap()
                .moves
                .is_empty()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shared_melonds_saves_stay() {
        let files = ["Noir.nds", "save/Noir.sav", "save/Autre.sav"];
        let (dir, emulator) = setup("range-partage", "melonDS", "nds", &files);
        config(&dir, "save");
        let plan = plan(&emulator, &[], &dir.join("neuf"), title).unwrap();
        assert_eq!(plan.moves.len(), 1);
        assert!(plan.melonds.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unplugged_melonds_saves_keep_their_folder() {
        let (dir, emulator) = setup("range-absent", "melonDS", "nds", &["Noir.nds"]);
        config(&dir, "absent");
        let plan = plan(&emulator, &[], &dir.join("neuf"), title).unwrap();
        assert_eq!(plan.moves.len(), 1);
        assert!(plan.melonds.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn first_melonds_copy_is_kept() {
        let (dir, _) = setup("range-copie", "melonDS", "nds", &[]);
        let file = config(&dir, "save");
        let copy = dir.join("emu/melonDS.toml.avant-gamarium");
        fs::write(&copy, "origine").unwrap();
        reset_melonds(&file).unwrap();
        assert_eq!(fs::read_to_string(copy).unwrap(), "origine");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_shared_by_two_consoles_stays() {
        let files = [
            "Zelda.nds",
            "Zelda.gba",
            "Zelda.sav",
            "Noir.nds",
            "Noir.sav",
        ];
        let (dir, emulator) = setup("range-dispute", "melonDS", "nds", &files);
        let other = Emulator {
            name: "mGBA".into(),
            extensions: "gba".into(),
            ..emulator.clone()
        };
        let all = [emulator.clone(), other];
        let root = dir.join("neuf");
        let plans = all.each_ref().map(|e| plan(e, &all, &root, title).unwrap());
        for plan in &plans {
            assert_eq!(plan.left.len(), 1);
            run(plan).unwrap();
        }
        assert!(emulator.roms_dir.join("Zelda.sav").is_file());
        assert!(root.join("DS/Zelda/Zelda.nds").is_file());
        assert!(root.join("DS/Noir/Noir.sav").is_file());
        assert!(console_dir(&root, "mGBA").join("Zelda/Zelda.gba").is_file());
        fs::remove_dir_all(&dir).unwrap();

        // Même dossier fixé dans melonDS : son réglage reste, donc sa sauvegarde aussi.
        let (dir, emulator) = setup("range-dispute-fixe", "melonDS", "nds", &files);
        config(&dir, "");
        let plan = plan(&emulator, &all, &dir.join("neuf"), title).unwrap();
        assert!(plan.melonds.is_none());
        assert!(
            plan.moves
                .iter()
                .all(|(from, _)| from.extension().unwrap() == "nds")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shared_folder_is_left_alone() {
        let (root, ps2) = setup("partage", "PCSX2", "iso, chd", &["A.iso", "B.chd"]);
        let cube = Emulator {
            name: "Dolphin".into(),
            extensions: "iso, rvz".into(),
            ..ps2.clone()
        };
        let all = [ps2.clone(), cube.clone()];
        let moved = |e: &Emulator| {
            let plan = plan(e, &all, &root.join("rangé"), title).unwrap();
            let names = plan.moves.iter().map(|(from, _)| stem(from));
            (names.collect::<Vec<_>>(), plan.left.len())
        };
        assert_eq!(moved(&ps2), (vec!["b".to_string()], 1));
        assert_eq!(moved(&cube), (vec![], 1));
    }

    #[test]
    fn save_goes_to_the_longest_name() {
        let files = ["Jeu.gba", "Jeu.fr.gba", "Jeu.sav", "Jeu.fr.sav"];
        let (root, emulator) = setup("prefixe", "mGBA", "gba", &files);
        let plan = plan(&emulator, &[], &root.join("rangé"), title).unwrap();
        for (from, to) in &plan.moves {
            assert!(to.parent().unwrap().ends_with(title(from)), "{to:?}");
        }
        assert_eq!(plan.moves.len(), 4);
    }

    #[test]
    fn updates_and_discs() {
        let files = [
            "Jeu [01001F5010DFA000].nsp",
            "Jeu [01001F5010DFA800][v1].nsp",
            "Seul [01002F5010DFA800][v1].nsp",
        ];
        let (dir, emulator) = setup("range-switch", "Ryujinx", "nsp", &files);
        let plan = plan(&emulator, &[], &dir.join("neuf"), title).unwrap();
        run(&plan).unwrap();
        let game = dir.join("neuf/Switch/Jeu");
        assert!(game.join(files[0]).is_file() && game.join(UPDATES).join(files[1]).is_file());
        assert!(emulator.roms_dir.join(files[2]).is_file());
        fs::remove_dir_all(dir).unwrap();

        let (dir, emulator) = setup(
            "range-cue",
            "Autre",
            "cue",
            &["A.cue", "A (Track 1).bin", "A (Track 2).bin"],
        );
        let cue = "FILE \"A (Track 1).bin\" BINARY\nFILE \"A (Track 2).bin\" BINARY\n";
        fs::write(emulator.roms_dir.join("A.cue"), cue).unwrap();
        assert_eq!(
            super::plan(&emulator, &[], &dir.join("neuf"), title)
                .unwrap()
                .moves
                .len(),
            3
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn games_dropped_in_the_root_are_sorted() {
        let files = [
            "DS/Noir/Noir.nds",
            "Blanc.nds",
            "Blanc.sav",
            "Jeu.iso",
            "a/Autre.nds",
        ];
        let (dir, base) = setup("range-vrac", "melonDS", "nds, iso", &files);
        let root = dir.join("vieux");
        // Le dossier existe déjà en minuscules : ses jeux déjà rangés ne bougent pas.
        let emulator = Emulator {
            roms_dir: root.join("ds"),
            ..base.clone()
        };
        let other = Emulator {
            name: "PCSX2".into(),
            extensions: "iso".into(),
            ..base
        };
        let plan = plan(&emulator, &[emulator.clone(), other], &root, title).unwrap();
        run(&plan).unwrap();
        assert_eq!(plan.moves.len(), 2);
        assert!(root.join("DS/Blanc/Blanc.nds").is_file());
        assert!(root.join("DS/Blanc/Blanc.sav").is_file());
        for kept in ["DS/Noir/Noir.nds", "Jeu.iso", "a/Autre.nds"] {
            assert!(root.join(kept).is_file(), "{kept}");
        }
        assert_eq!(plan.left.len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failure_puts_everything_back() {
        let (dir, emulator) = setup("range-retour", "Autre", "iso", &["A.iso", "B.iso"]);
        let plan = plan(&emulator, &[], &dir.join("neuf"), title).unwrap();
        // Le second fichier trouve la place prise après la préparation.
        let busy = &plan.moves[1].1;
        fs::create_dir_all(busy.parent().unwrap()).unwrap();
        fs::write(busy, "à garder").unwrap();
        assert!(run(&plan).is_err());
        assert!(plan.moves.iter().all(|(from, _)| from.is_file()));
        assert_eq!(fs::read_to_string(busy).unwrap(), "à garder");
        assert!(!plan.moves[0].1.exists());
        assert!(super::plan(&emulator, &[], &dir.join("neuf"), title).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

use crate::banners::plain;
use crate::emulation::is_switch_addon;
use crate::journal::Session;
use crate::padkeys::PadKeys;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Launch {
    Uri(String),
    Exe {
        path: PathBuf,
        args: String,
        dir: PathBuf,
    },
}

/// Copie de la bibliothèque faite à chaque ouverture réussie.
const PREVIOUS: &str = "library.precedente.json";

/// Plateforme des jeux ajoutés à la main.
pub const MANUAL: &str = "Ajoutés à la main";

/// Ce qu'un scan découvre. Remplacé à chaque scan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub id: String,
    pub name: String,
    pub install_dir: PathBuf,
    pub launch: Launch,
    pub cover: Option<PathBuf>,
    /// Image large du bandeau.
    pub hero: Option<PathBuf>,
    /// Image, ou fichier dont on extrait l'icône : programme, jeu DS ou 3DS.
    pub icon: Option<PathBuf>,
    /// Temps de jeu en minutes, compté par la plateforme.
    #[serde(default)]
    pub playtime: Option<u64>,
    /// Dernier lancement connu de la plateforme.
    #[serde(default)]
    pub store_played: Option<u64>,
}

/// Un jeu trouvé, plus les choix de l'utilisateur, conservés d'un scan à l'autre.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Game {
    #[serde(flatten)]
    pub found: Found,
    pub source: String,
    pub installed: bool,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub custom_cover: Option<PathBuf>,
    /// Nom choisi par l'utilisateur. Le fichier du jeu n'est jamais renommé.
    #[serde(default)]
    pub custom_name: Option<String>,
    #[serde(default)]
    pub last_played: Option<u64>,
    /// Secondes de jeu comptées par Gamarium.
    #[serde(default)]
    pub counted: u64,
    /// Parties datées, pour le carnet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<Session>,
    /// Listes choisies par le joueur : « À finir », « Entre potes ».
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lists: Vec<String>,
    /// Place prise sur le disque, en octets, à la dernière mesure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Touches envoyées par la manette pendant la partie. Jeux PC seulement.
    #[serde(default, skip_serializing_if = "PadKeys::is_empty")]
    pub pad_keys: PadKeys,
}

impl Game {
    pub fn name(&self) -> &str {
        self.custom_name.as_deref().unwrap_or(&self.found.name)
    }

    /// Un nom vide rend le nom d'origine.
    pub fn rename(&mut self, name: &str) {
        let name = name.trim();
        self.custom_name = (!name.is_empty() && name != self.found.name).then(|| name.into());
    }

    /// Temps de jeu en minutes : celui de la plateforme, ou celui de Gamarium s'il est plus grand.
    pub fn playtime(&self) -> Option<u64> {
        let counted = Some(self.counted / 60).filter(|&m| m > 0);
        self.found.playtime.max(counted)
    }

    /// Même liste si seuls les majuscules ou les accents changent.
    pub fn in_list(&self, list: &str) -> bool {
        self.lists.iter().any(|l| plain(l) == plain(list))
    }

    pub fn set_list(&mut self, list: &str, on: bool) {
        if !on {
            self.lists.retain(|l| plain(l) != plain(list));
        } else if !self.in_list(list) {
            self.lists.push(list.into());
        }
    }

    /// Où est le jeu sur le disque : son dossier, ou son seul fichier.
    fn place(&self) -> PathBuf {
        match &self.found.launch {
            _ if self.is_rom() => PathBuf::from(&self.found.id["rom:".len()..]),
            Launch::Exe { path, .. } if is_shared(&self.found.install_dir) => path.clone(),
            _ => self.found.install_dir.clone(),
        }
    }

    pub fn is_rom(&self) -> bool {
        self.found.id.starts_with("rom:")
    }

    pub fn cover(&self) -> Option<&PathBuf> {
        self.custom_cover.as_ref().or(self.found.cover.as_ref())
    }

    /// Possédé mais pas installé : `launch` ouvre alors l'installation.
    pub fn installable(&self) -> bool {
        !self.installed && self.found.install_dir.as_os_str().is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Emulator {
    pub name: String,
    pub exe: PathBuf,
    pub args: String,
    pub roms_dir: PathBuf,
    pub extensions: String,
}

#[derive(Clone)]
pub struct Scan {
    pub source: String,
    pub games: Vec<Found>,
    /// Jeux possédés mais non installés. Leur `launch` ouvre l'installation.
    pub owned: Vec<Found>,
    pub errors: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Sort {
    #[default]
    Name,
    Recent,
    Played,
    Size,
    Source,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    /// Faux tant que l'écran de démarrage n'a pas été validé.
    pub configured: bool,
    pub theme: String,
    pub sort: Sort,
    /// Sections repliées. `None` : jamais changées.
    pub closed: Option<[bool; 3]>,
    /// Ne pas réduire Gamarium pendant une partie.
    pub stay_open: bool,
    /// Ne pas fermer Steam ou Epic après une partie.
    pub keep_launchers: bool,
    /// Dernier dossier choisi pour installer un jeu Epic.
    pub epic_dir: PathBuf,
    /// Dernier dossier choisi pour installer un jeu GOG.
    pub gog_dir: PathBuf,
    /// Plateformes que l'utilisateur ne veut pas voir.
    pub disabled: Vec<String>,
    /// Ordre des plateformes choisi en les faisant glisser.
    pub order: Vec<String>,
    pub emulators: Vec<Emulator>,
    /// Dossier choisi pour ranger les jeux d'émulateur. Vide : celui par défaut.
    pub games_root: PathBuf,
    pub games: Vec<Game>,
}

impl Library {
    pub fn enabled(&self, source: &str) -> bool {
        !self.disabled.iter().any(|d| d == source)
    }

    /// Dossier unique des jeux : celui choisi, sinon celui que les émulateurs partagent déjà.
    pub fn games_root(&self) -> PathBuf {
        if !self.games_root.as_os_str().is_empty() {
            return self.games_root.clone();
        }
        if let [first, others @ ..] = self.emulators.as_slice()
            && !others.is_empty()
            && let Some(root) = first.roms_dir.parent()
            && others.iter().all(|e| e.roms_dir.parent() == Some(root))
        {
            return root.into();
        }
        crate::tidy::default_root()
    }

    /// Après un rangement, chaque jeu garde son favori, son nom et son affiche.
    pub fn follow_move(&mut self, emulator: &str, dir: &Path, moves: &[(PathBuf, PathBuf)]) {
        for e in self.emulators.iter_mut().filter(|e| e.name == emulator) {
            e.roms_dir = dir.into();
        }
        let id = |path: &Path| format!("rom:{}", path.to_string_lossy().to_lowercase());
        let moved: HashMap<_, _> = moves.iter().map(|(a, b)| (id(a), id(b))).collect();
        for game in &mut self.games {
            if let Some(new) = moved.get(&game.found.id) {
                game.found.id = new.clone();
            }
        }
    }

    /// Listes du joueur, avec le nombre de jeux affichés dans chacune.
    pub fn lists(&self) -> Vec<(String, usize)> {
        let mut lists: Vec<(String, usize)> = Vec::new();
        for game in self.games.iter().filter(|g| self.shown(g)) {
            for list in &game.lists {
                match lists.iter_mut().find(|(l, _)| plain(l) == plain(list)) {
                    Some((_, n)) => *n += 1,
                    None => lists.push((list.clone(), 1)),
                }
            }
        }
        lists.sort_by_cached_key(|(l, _)| plain(l));
        lists
    }

    /// Emplacement de chaque jeu installé, par identifiant.
    pub fn places(&self) -> Vec<(String, PathBuf)> {
        let games = self.games.iter().filter(|g| g.installed);
        games
            .map(|g| (g.found.id.clone(), g.place()))
            .filter(|(_, place)| !place.as_os_str().is_empty())
            .collect()
    }

    pub fn is_emulator(&self, source: &str) -> bool {
        self.emulators.iter().any(|e| e.name == source)
    }

    /// Clé de tri d'une plateforme : boutiques, puis émulateurs, chacun dans l'ordre choisi.
    pub fn rank(&self, source: &str) -> (bool, usize, bool, String) {
        let place = self.order.iter().position(|s| s == source);
        (
            self.is_emulator(source),
            place.unwrap_or(usize::MAX),
            source == MANUAL,
            source.to_lowercase(),
        )
    }

    /// Met `source` à la place de `target`. Refusé entre une boutique et un émulateur.
    pub fn move_source(&mut self, shown: &[String], source: &str, target: &str) -> bool {
        let place = |name: &str| shown.iter().position(|s| s == name);
        let (Some(from), Some(to)) = (place(source), place(target)) else {
            return false;
        };
        if from == to || self.is_emulator(source) != self.is_emulator(target) {
            return false;
        }
        let mut order = shown.to_vec();
        let moved = order.remove(from);
        order.insert(to, moved);
        // Une plateforme masquée ou sans jeu garde sa place parmi les autres absentes.
        let absent = self.order.iter().filter(|s| !shown.contains(s));
        order.extend(absent.cloned());
        self.order = order;
        true
    }

    pub fn shown(&self, game: &Game) -> bool {
        !game.hidden && self.enabled(&game.source)
    }

    /// Les jeux ajoutés à la main n'existent que dans la bibliothèque : on les relit d'ici.
    /// Un programme disparu rend le jeu non installé, sans le retirer.
    pub fn manual(&self) -> Scan {
        let present =
            |g: &&Game| matches!(&g.found.launch, Launch::Exe { path, .. } if path.is_file());
        let games = self.games.iter().filter(|g| g.source == MANUAL);
        Scan {
            source: MANUAL.into(),
            games: games.filter(present).map(|g| g.found.clone()).collect(),
            owned: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// Ajoute un jeu à la main, ou modifie celui qui a le même identifiant.
    pub fn set_manual(&mut self, mut found: Found) {
        if let Some(game) = self.games.iter_mut().find(|g| g.found.id == found.id) {
            if game.found.name != found.name {
                // L'affiche est cherchée par nom.
                (found.cover, found.hero) = (None, None);
            }
            game.found = found;
            game.installed = true;
        } else {
            self.games.push(Game {
                found,
                source: MANUAL.into(),
                installed: true,
                favorite: false,
                hidden: false,
                custom_cover: None,
                custom_name: None,
                last_played: None,
                counted: 0,
                sessions: Vec::new(),
                lists: Vec::new(),
                size: None,
                pad_keys: PadKeys::default(),
            });
        }
    }

    /// Un fichier illisible est mis de côté, jamais écrasé.
    pub fn load(path: &Path) -> Result<(Self, Option<String>), String> {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
            Err(e) => return Err(format!("Lecture de {} : {e}", path.display())),
        };
        match serde_json::from_str(&text) {
            Ok(lib) => {
                // Échec sans gravité : la copie d'avant reste.
                let _ = fs::copy(path, path.with_file_name(PREVIOUS));
                Ok((lib, None))
            }
            Err(e) => {
                let backup = path.with_file_name(format!("library.illisible-{}.json", now()));
                fs::rename(path, &backup)
                    .map_err(|e| format!("Sauvegarde de {} : {e}", path.display()))?;
                let previous = fs::read_to_string(path.with_file_name(PREVIOUS)).ok();
                let previous = previous.and_then(|text| serde_json::from_str(&text).ok());
                let what = match previous {
                    Some(_) => "Celle de la dernière ouverture est reprise. ",
                    None => "",
                };
                let msg = format!(
                    "Bibliothèque illisible ({e}). {what}Fichier abîmé gardé dans {}",
                    backup.display()
                );
                Ok((previous.unwrap_or_default(), Some(msg)))
            }
        }
    }

    /// Écrit à côté puis renomme : une coupure ne laisse pas un fichier tronqué.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let tmp = path.with_extension("json.tmp");
        let write = || -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(&serde_json::to_vec_pretty(self)?)?;
            file.sync_all()?;
            fs::rename(&tmp, path)
        };
        write().map_err(|e| format!("Enregistrement de {} : {e}", path.display()))
    }

    /// Émulateurs absents de `emulators`, avec le nombre de jeux qui partiraient avec eux.
    /// Un émulateur renommé garde ses jeux : il n'est pas compté.
    pub fn dropped(&self, emulators: &[Emulator]) -> Vec<(&str, usize)> {
        let known = |name: &str| self.emulators.iter().any(|e| e.name == name);
        self.emulators
            .iter()
            .filter(|old| {
                !emulators
                    .iter()
                    .any(|e| e.name == old.name || !known(&e.name) && e.roms_dir == old.roms_dir)
            })
            .map(|old| {
                let games = self.games.iter().filter(|g| g.source == old.name);
                (old.name.as_str(), games.count())
            })
            .filter(|(_, games)| *games > 0)
            .collect()
    }

    /// Images arrivées après l'analyse.
    pub fn set_images(&mut self, scans: Vec<Scan>) {
        let found = scans
            .into_iter()
            .flat_map(|s| s.games.into_iter().chain(s.owned));
        let mut found: HashMap<String, Found> = found.map(|f| (f.id.clone(), f)).collect();
        for game in &mut self.games {
            if let Some(new) = found.remove(&game.found.id) {
                game.found.cover = new.cover;
                game.found.hero = new.hero;
                game.found.icon = new.icon;
            }
        }
    }

    /// ROM déplacée hors de Gamarium : l'ancienne entrée rejoint la nouvelle, reconnue au nom du
    /// fichier. Avec plusieurs copies ou deux noms choisis, on ne devine pas.
    fn follow_moved_roms(&mut self, seen: &HashSet<String>) {
        let file = |g: &Game| Path::new(&g.found.id).file_name().map(OsStr::to_owned);
        let gone = |g: &Game| g.is_rom() && !g.installed && !seen.contains(&g.found.id);
        let mut i = 0;
        while i < self.games.len() {
            let old = &self.games[i];
            let same = |g: &Game| g.installed && g.source == old.source && file(g) == file(old);
            let mut copies = (0..self.games.len()).filter(|&j| same(&self.games[j]));
            let (Some(new), None, true) = (copies.next(), copies.next(), gone(old)) else {
                i += 1;
                continue;
            };
            if old.custom_name.is_some() && self.games[new].custom_name.is_some() {
                i += 1;
                continue;
            }
            let old = old.clone();
            let game = &mut self.games[new];
            game.favorite |= old.favorite;
            game.hidden |= old.hidden;
            game.counted += old.counted;
            game.sessions.extend(old.sessions);
            game.sessions.sort_by_key(|s| s.at);
            for list in old.lists {
                game.set_list(&list, true);
            }
            game.last_played = game.last_played.max(old.last_played);
            game.custom_name = game.custom_name.take().or(old.custom_name);
            game.custom_cover = game.custom_cover.take().or(old.custom_cover);
            self.games.remove(i);
        }
    }

    pub fn apply(&mut self, scans: Vec<Scan>) -> Vec<String> {
        let mut index: HashMap<String, usize> = self
            .games
            .iter()
            .enumerate()
            .map(|(i, g)| (g.found.id.clone(), i))
            .collect();
        let sources: HashSet<String> = scans.iter().map(|s| s.source.clone()).collect();
        let mut errors = Vec::new();
        let mut seen = HashSet::new();
        let mut incomplete = HashSet::new();

        for scan in scans {
            if !scan.errors.is_empty() {
                incomplete.insert(scan.source.clone());
            }
            errors.extend(
                scan.errors
                    .into_iter()
                    .map(|e| format!("{} : {e}", scan.source)),
            );
            let installed = scan.games.into_iter().map(|g| (g, true));
            let owned = scan.owned.into_iter().map(|g| (g, false));
            for (found, installed) in installed.chain(owned) {
                if !seen.insert(found.id.clone()) {
                    continue;
                }
                if let Some(&i) = index.get(&found.id) {
                    let game = &mut self.games[i];
                    // Manifeste illisible : le jeu paraît seulement possédé, on garde l'ancien état.
                    if game.installed && !installed && incomplete.contains(&scan.source) {
                        continue;
                    }
                    game.last_played = game.last_played.max(found.store_played);
                    game.found = found;
                    game.source = scan.source.clone();
                    game.installed = installed;
                } else {
                    index.insert(found.id.clone(), self.games.len());
                    self.games.push(Game {
                        last_played: found.store_played,
                        found,
                        source: scan.source.clone(),
                        installed,
                        favorite: false,
                        hidden: false,
                        custom_cover: None,
                        custom_name: None,
                        counted: 0,
                        sessions: Vec::new(),
                        lists: Vec::new(),
                        size: None,
                        pad_keys: PadKeys::default(),
                    });
                }
            }
        }
        // Mises à jour Switch prises pour des jeux par une ancienne version.
        self.games
            .retain(|g| !g.is_rom() || !is_switch_addon(Path::new(&g.found.id)));
        // Un scan en erreur ne prouve pas qu'un jeu a disparu.
        for game in &mut self.games {
            if !seen.contains(&game.found.id) && !incomplete.contains(&game.source) {
                game.installed = false;
            }
        }
        self.follow_moved_roms(&seen);
        if incomplete.is_empty() {
            self.games.retain(|g| sources.contains(&g.source));
        }
        errors
    }
}

/// Dossier qui contient bien d'autres choses qu'un jeu : Bureau, Téléchargements, racine d'un disque.
pub fn is_shared(dir: &Path) -> bool {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let (Some(home), Some(parent)) = (home, dir.parent()) else {
        return dir.parent().is_none();
    };
    let cloud = parent.file_name().unwrap_or_default().to_string_lossy();
    dir == home || parent == home || parent.parent() == Some(&home) && cloud.starts_with("OneDrive")
}

/// Octets pris par un fichier, ou par tout un dossier. Un lien vers ailleurs n'est pas suivi.
pub fn size(place: &Path) -> Option<u64> {
    let info = fs::metadata(place).ok()?;
    if info.is_file() {
        return Some(info.len());
    }
    let mut total = 0;
    let mut dirs = vec![place.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => dirs.push(entry.path()),
                _ => total += entry.metadata().map_or(0, |m| m.len()),
            }
        }
    }
    Some(total)
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// ShellExecute plutôt que Command : gère les URI et les jeux qui exigent l'élévation.
fn shell_open(file: &OsStr, args: &str, dir: &Path) -> Result<(), String> {
    let wide = |s: &OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let (wfile, wargs, wdir) = (wide(file), wide(args.as_ref()), wide(dir.as_os_str()));
    // SAFETY: les trois tampons finissent par un zéro et vivent jusqu'à la fin de l'appel.
    let code = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            wfile.as_ptr(),
            wargs.as_ptr(),
            wdir.as_ptr(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!(
            "Impossible d'ouvrir {} (code Windows {code})",
            file.to_string_lossy()
        ))
    }
}

pub fn launch(launch: &Launch) -> Result<(), String> {
    match launch {
        Launch::Uri(uri) => shell_open(uri.as_ref(), "", Path::new("")),
        Launch::Exe { path, args, dir } => shell_open(path.as_os_str(), args, dir),
    }
}

pub fn open_folder(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("Dossier introuvable : {}", dir.display()));
    }
    shell_open(dir.as_os_str(), "", Path::new(""))
}

#[cfg(test)]
pub fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gamarium-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(source: &str, ids: &[&str], errors: &[&str]) -> Scan {
        Scan {
            source: source.into(),
            games: ids
                .iter()
                .map(|id| Found {
                    id: id.to_string(),
                    name: id.to_string(),
                    install_dir: PathBuf::new(),
                    launch: Launch::Uri(String::new()),
                    cover: None,
                    hero: None,
                    icon: None,
                    playtime: None,
                    store_played: None,
                })
                .collect(),
            owned: Vec::new(),
            errors: errors.iter().map(|e| e.to_string()).collect(),
        }
    }

    #[test]
    fn rescan_keeps_user_choices() {
        let mut lib = Library::default();
        lib.apply(vec![scan("Steam", &["a", "b"], &[])]);
        lib.games[0].favorite = true;
        lib.games[0].rename(" Nuzlocke ");

        // Source en erreur : rien n'est déclaré désinstallé.
        assert_eq!(lib.apply(vec![scan("Steam", &["b"], &["x"])]).len(), 1);
        assert!(lib.games[0].installed);

        lib.apply(vec![scan("Steam", &["b"], &[])]);
        assert!(!lib.games[0].installed);

        lib.apply(vec![scan("Steam", &["a", "b"], &[])]);
        assert_eq!(lib.games.len(), 2);
        assert!(lib.games[0].installed && lib.games[0].favorite);
        assert_eq!(lib.games[0].name(), "Nuzlocke");
        lib.games[0].rename(" ");
        assert_eq!(lib.games[0].name(), lib.games[0].found.name);
    }

    #[test]
    fn owned_games_are_not_installed() {
        let owned = |errors: &[&str]| {
            let mut scan = scan("Steam", &["a"], errors);
            scan.owned = std::mem::take(&mut scan.games);
            scan.owned[0].store_played = Some(50);
            vec![scan]
        };
        let mut lib = Library::default();
        lib.apply(vec![scan("Steam", &["a"], &[])]);
        lib.games[0].last_played = Some(90);

        lib.apply(owned(&["manifeste illisible"]));
        assert!(lib.games[0].installed);

        lib.apply(owned(&[]));
        assert!(!lib.games[0].installed);
        assert!(lib.games[0].installable());
        assert_eq!(lib.games[0].last_played, Some(90));
    }

    #[test]
    fn moved_games_keep_user_choices() {
        let mut lib = Library {
            emulators: vec![Emulator {
                name: "melonDS".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        lib.apply(vec![scan("melonDS", &["rom:c:\\vieux\\été.nds"], &[])]);
        lib.games[0].rename("Nuzlocke");
        let moves = [("C:\\Vieux\\Été.nds".into(), "C:\\Neuf\\DS\\Été.nds".into())];
        lib.follow_move("melonDS", Path::new("C:\\Neuf\\DS"), &moves);
        assert_eq!(lib.emulators[0].roms_dir, Path::new("C:\\Neuf\\DS"));
        lib.apply(vec![scan("melonDS", &["rom:c:\\neuf\\ds\\été.nds"], &[])]);
        assert_eq!(lib.games.len(), 1);
        assert!(lib.games[0].installed && lib.games[0].name() == "Nuzlocke");
    }

    #[test]
    fn games_root_is_the_shared_folder() {
        let emulator = |dir: &str| Emulator {
            roms_dir: dir.into(),
            ..Default::default()
        };
        let mut library = Library {
            emulators: vec![emulator("C:\\JEUX\\ds")],
            ..Default::default()
        };
        // Un seul émulateur ne suffit pas : son dossier parent peut être n'importe quoi.
        assert_eq!(library.games_root(), crate::tidy::default_root());
        library.emulators.push(emulator("C:\\JEUX\\3ds"));
        assert_eq!(library.games_root(), Path::new("C:\\JEUX"));
        library.emulators.push(emulator("D:\\switch"));
        assert_eq!(library.games_root(), crate::tidy::default_root());
        library.games_root = "E:\\Jeux".into();
        assert_eq!(library.games_root(), Path::new("E:\\Jeux"));
    }

    #[test]
    fn sources_are_grouped_and_movable() {
        let mut library = Library {
            emulators: ["melonDS", "Azahar"]
                .map(|name| Emulator {
                    name: name.into(),
                    ..Default::default()
                })
                .into(),
            ..Default::default()
        };
        let sorted = |library: &Library| {
            let mut names = ["melonDS", MANUAL, "Steam", "Azahar", "Epic"].map(String::from);
            names.sort_by_cached_key(|s| library.rank(s));
            names
        };
        let names = sorted(&library);
        assert_eq!(names, ["Epic", "Steam", MANUAL, "Azahar", "melonDS"]);
        assert!(!library.move_source(&names, "Epic", "Azahar"));
        assert!(!library.move_source(&names, "Epic", "Epic"));

        library.order = vec!["GOG".into()];
        assert!(library.move_source(&names, "Epic", MANUAL));
        let names = sorted(&library);
        assert_eq!(names, ["Steam", MANUAL, "Epic", "Azahar", "melonDS"]);
        assert!(library.move_source(&names, "melonDS", "Azahar"));
        let names = sorted(&library);
        assert_eq!(names, ["Steam", MANUAL, "Epic", "melonDS", "Azahar"]);
        assert!(library.order.contains(&"GOG".into()));
    }

    #[test]
    fn removed_emulator_drops_its_games_but_rename_keeps_them() {
        let mut lib = Library::default();
        lib.apply(vec![scan("PCSX2", &["rom"], &[])]);
        lib.games[0].favorite = true;
        lib.apply(vec![scan("PS2", &["rom"], &[])]);
        assert!(lib.games[0].favorite && lib.games[0].source == "PS2");
        lib.apply(vec![scan("Steam", &[], &[])]);
        assert!(lib.games.is_empty());
    }

    #[test]
    fn moved_roms_keep_their_history() {
        let mut lib = Library::default();
        lib.apply(vec![scan(
            "DS",
            &["rom:c:\\ds\\a.nds", "rom:c:\\ds\\b.nds"],
            &[],
        )]);
        for game in &mut lib.games {
            (game.favorite, game.counted, game.last_played) = (true, 60, Some(5));
            game.sessions = vec![Session { at: 5, seconds: 60 }];
        }
        // « a » est déplacé. « b » disparaît, mais deux copies existent : on ne devine pas.
        let moved = [
            "rom:c:\\ds\\x\\a.nds",
            "rom:c:\\ds\\1\\b.nds",
            "rom:c:\\ds\\2\\b.nds",
        ];
        lib.apply(vec![scan("DS", &moved, &[])]);
        assert_eq!(lib.games.len(), 4);
        let a = lib.games.iter().find(|g| g.found.id == moved[0]).unwrap();
        assert!(a.installed && a.favorite);
        assert_eq!((a.counted, a.last_played), (60, Some(5)));
        assert_eq!(a.sessions, [Session { at: 5, seconds: 60 }]);
    }

    #[test]
    fn only_removed_emulators_are_dropped() {
        let emulator = |name: &str, dir: &str| Emulator {
            name: name.into(),
            roms_dir: dir.into(),
            ..Default::default()
        };
        let mut lib = Library {
            emulators: vec![emulator("melonDS", "ds"), emulator("Azahar", "3ds")],
            ..Default::default()
        };
        lib.apply(vec![
            scan("melonDS", &["a", "b"], &[]),
            scan("Azahar", &[], &[]),
        ]);
        assert_eq!(lib.dropped(&[]), [("melonDS", 2)]);
        assert!(lib.dropped(&[emulator("DS", "ds")]).is_empty());
        assert!(lib.dropped(&[emulator("melonDS", "ailleurs")]).is_empty());
    }

    #[test]
    fn counted_time_survives_scans_and_yields_to_the_store() {
        let mut lib = Library::default();
        lib.apply(vec![scan("Epic", &["a"], &[])]);
        assert_eq!(lib.games[0].playtime(), None);
        lib.games[0].counted = 7200;
        lib.apply(vec![scan("Epic", &["a"], &[])]);
        assert_eq!(lib.games[0].playtime(), Some(120));
        lib.games[0].found.playtime = Some(300);
        assert_eq!(lib.games[0].playtime(), Some(300));
    }

    #[test]
    fn manual_games_survive_scans() {
        let dir = test_dir("manuel");
        let exe = dir.join("jeu.exe");
        fs::write(&exe, "").unwrap();
        let mut found = scan("", &["manuel:1"], &[]).games.remove(0);
        found.install_dir = dir.clone();
        found.cover = Some("affiche".into());
        found.launch = Launch::Exe {
            path: exe.clone(),
            args: String::new(),
            dir: dir.clone(),
        };
        let mut lib = Library::default();
        lib.set_manual(found.clone());
        lib.games[0].favorite = true;
        lib.apply(vec![lib.manual()]);
        assert!(lib.games[0].installed && lib.games[0].favorite);

        found.name = "Autre".into();
        lib.set_manual(found);
        assert_eq!(lib.games.len(), 1);
        assert!(lib.games[0].found.cover.is_none() && lib.games[0].favorite);

        fs::remove_file(&exe).unwrap();
        lib.apply(vec![lib.manual()]);
        assert!(!lib.games[0].installed && !lib.games[0].installable());
        fs::write(&exe, "").unwrap();
        lib.apply(vec![lib.manual()]);
        assert!(lib.games[0].installed);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lists_ignore_case_and_hidden_games() {
        let mut lib = Library::default();
        lib.apply(vec![scan("Steam", &["a", "b", "c"], &[])]);
        lib.games[0].set_list("À finir", true);
        lib.games[1].set_list("a FINIR", true);
        lib.games[1].set_list("À finir", true);
        lib.games[2].set_list("Potes", true);
        lib.games[2].hidden = true;
        assert_eq!(lib.lists(), [("À finir".to_string(), 2)]);
        lib.games[1].set_list("à finir", false);
        assert!(lib.games[1].lists.is_empty());
    }

    #[test]
    fn sizes_and_shared_folders() {
        let dir = test_dir("taille");
        fs::create_dir_all(dir.join("a\\b")).unwrap();
        fs::write(dir.join("un"), "123").unwrap();
        fs::write(dir.join("a\\b\\deux"), "4567").unwrap();
        assert_eq!(size(&dir), Some(7));
        assert_eq!(size(&dir.join("un")), Some(3));
        assert_eq!(size(&dir.join("absent")), None);
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
        assert!(is_shared(&home.join("Desktop")) && is_shared(Path::new("D:\\")));
        assert!(is_shared(&home.join("OneDrive\\Bureau")));
        assert!(!is_shared(&home.join("Desktop\\Jeu")) && !is_shared(Path::new("D:\\Jeu")));
    }

    #[test]
    fn save_load_and_unreadable_file() {
        let path = test_dir("library").join("library.json");
        let mut lib = Library::default();
        lib.apply(vec![scan("Steam", &["a"], &[])]);
        lib.save(&path).unwrap();
        lib.save(&path).unwrap();
        assert_eq!(Library::load(&path).unwrap().0.games.len(), 1);

        fs::write(&path, "{cassé").unwrap();
        let (lib, warning) = Library::load(&path).unwrap();
        // La bibliothèque de la dernière ouverture revient.
        assert!(lib.games.len() == 1 && warning.is_some());
        let kept = fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(kept, 2);

        fs::remove_file(path.with_file_name(PREVIOUS)).unwrap();
        fs::write(&path, "{cassé").unwrap();
        assert!(Library::load(&path).unwrap().0.games.is_empty());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}

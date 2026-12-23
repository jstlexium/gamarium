//! Lance un jeu sans montrer son launcher, puis ferme ce launcher si Gamarium l'a ouvert.

use crate::library::{self, Found, Launch};
use crate::stores;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

const POLL: Duration = Duration::from_secs(5);
/// Laisse au launcher le temps d'envoyer les sauvegardes, et au jeu celui de redémarrer.
const GRACE: Duration = Duration::from_secs(60);
/// Une mise à jour peut retarder l'arrivée du jeu. Ensuite, on ne ferme plus rien.
const START_LIMIT: Duration = Duration::from_secs(30 * 60);
const STEAM_CLOSE_LIMIT: Duration = Duration::from_secs(40);
/// Un jeu peut se fermer puis se rouvrir en démarrant : la partie n'est pas finie pour autant.
const RESTART: Duration = Duration::from_secs(15);
/// Livrés avec certains jeux, mais aussi utilisés par Epic ou par Windows.
const SHARED: [&str; 3] = [
    "epicwebhelper.exe",
    "msedgewebview2.exe",
    "crashreportclient.exe",
];

/// Launchers ouverts par Gamarium, avec les jeux lancés dessus.
static WATCHES: LazyLock<Mutex<HashMap<&'static str, Watch>>> = LazyLock::new(Default::default);

struct Watch {
    /// Programmes des jeux lancés, en minuscules.
    games: HashSet<String>,
    /// Le jeu est apparu depuis le dernier « Jouer ».
    seen: bool,
    /// Dernier « Jouer », ou dernière fois que le jeu a été vu.
    since: Instant,
    /// On lui a déjà demandé de se fermer.
    asked: bool,
}

#[derive(Debug, PartialEq)]
enum Next {
    Wait,
    Close,
    Forget,
}

impl Watch {
    fn next(&mut self, game: bool, launcher: bool, now: Instant) -> Next {
        if game {
            self.seen = true;
            self.since = now;
            return Next::Wait;
        }
        let idle = now.duration_since(self.since);
        match self.seen {
            // Fermé par le joueur : s'il le rouvre, il est à lui.
            true if !launcher => Next::Forget,
            true if idle >= GRACE => Next::Close,
            false if idle >= START_LIMIT => Next::Forget,
            _ => Next::Wait,
        }
    }
}

/// Ce que devient une partie lancée.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Windows a accepté le lancement. Le jeu n'est pas forcément déjà là.
    Opened,
    Failed(String),
    Started,
    Played(Duration),
    Ended,
}

/// Chronomètre d'une partie.
struct Clock {
    launched: Instant,
    last: Instant,
    /// Dernière fois que le jeu a été vu.
    seen: Option<Instant>,
}

impl Clock {
    fn next(&mut self, game: bool, now: Instant) -> Option<Event> {
        // Borné : la mise en veille du PC n'est pas du temps de jeu.
        let step = now.duration_since(self.last).min(2 * POLL);
        self.last = now;
        match (game, self.seen.replace(now)) {
            (true, None) => Some(Event::Started),
            (true, Some(_)) => Some(Event::Played(step)),
            (false, seen) => {
                self.seen = seen;
                let (since, limit) = match seen {
                    Some(seen) => (seen, RESTART),
                    None => (self.launched, START_LIMIT),
                };
                (now.duration_since(since) >= limit).then_some(Event::Ended)
            }
        }
    }
}

/// Lance le jeu et suit la partie. `wake` est appelé avant l'envoi de chaque événement.
/// `account` : compte Steam à connecter d'abord.
pub fn play(
    found: &Found,
    account: Option<String>,
    close_launcher: bool,
    wake: impl Fn(&Event) + Send + 'static,
) -> Receiver<Event> {
    let (sender, receiver) = channel();
    let found = found.clone();
    thread::spawn(move || {
        let send = |event: Event| {
            let woken = event.clone();
            let sent = sender.send(event).is_ok();
            wake(&woken);
            sent
        };
        // Steam déjà ouvert par le joueur : le changement de compte ne le rend pas à fermer.
        let switched = account.map_or(Ok(false), |login| switch_steam(&login));
        let before = processes();
        let opened = switched.and_then(|reopened| open(&found, close_launcher && !reopened));
        if let Err(e) = opened {
            send(Event::Failed(e));
            return;
        }
        if !send(Event::Opened) {
            return;
        }
        let Some(before) = before else { return };
        let names = match &found.launch {
            // Le dossier d'une ROM ne contient pas l'émulateur.
            Launch::Exe { path, .. } if found.id.starts_with("rom:") => {
                HashSet::from([file_name(path)])
            }
            _ => programs(&found.install_dir),
        };
        let now = Instant::now();
        let mut clock = Clock {
            launched: now,
            last: now,
            seen: None,
        };
        loop {
            thread::sleep(POLL);
            let Some(running) = processes() else { continue };
            // Un programme déjà ouvert avant « Jouer » n'est pas cette partie.
            let game = running
                .iter()
                .any(|(id, name)| names.contains(name) && !before.contains_key(id));
            let Some(event) = clock.next(game, Instant::now()) else {
                continue;
            };
            let ended = event == Event::Ended;
            if !send(event) || ended {
                return;
            }
        }
    });
    receiver
}

/// Ferme Steam s'il est ouvert, puis choisit le compte de sa prochaine ouverture.
/// Rend vrai si Steam était ouvert.
fn switch_steam(login: &str) -> Result<bool, String> {
    let exe = stores::launcher_exe("Steam").ok_or("Steam est introuvable.")?;
    let name = file_name(&exe);
    let open = || running().is_none_or(|names| names.contains(&name));
    let was_open = open();
    if was_open {
        if steam_game_running() {
            return Err("Un jeu Steam est ouvert : ferme-le avant de changer de compte.".into());
        }
        if downloading("Steam") {
            return Err("Steam télécharge : attends la fin avant de changer de compte.".into());
        }
        close("Steam", &exe, &name, false).map_err(|e| format!("Fermeture de Steam : {e}"))?;
        let asked = Instant::now();
        while open() {
            if asked.elapsed() > STEAM_CLOSE_LIMIT {
                return Err("Steam ne se ferme pas : ferme-le, puis réessaie.".into());
            }
            thread::sleep(Duration::from_millis(300));
        }
    }
    stores::set_steam_account(login)?;
    Ok(was_open)
}

fn open(found: &Found, close_launcher: bool) -> Result<(), String> {
    let store = match found.id.split(':').next() {
        Some("steam") => "Steam",
        Some("epic") => "Epic",
        _ => return library::launch(&found.launch),
    };
    let Some(exe) = stores::launcher_exe(store) else {
        return library::launch(&found.launch);
    };
    let name = file_name(&exe);
    let opened = running().is_some_and(|r| !r.contains(&name));
    match silent_steam(&found.launch, &exe) {
        Some(silent) if opened => library::launch(&silent)?,
        _ => library::launch(&found.launch)?,
    }
    if !close_launcher {
        return Ok(());
    }
    let dir = found.install_dir.clone();
    thread::spawn(move || {
        let games = programs(&dir);
        let mut watches = WATCHES.lock().unwrap();
        if let Some(watch) = watches.get_mut(store) {
            watch.games.extend(games);
            watch.seen = false;
            watch.since = Instant::now();
            watch.asked = false;
        } else if opened {
            let watch = Watch {
                games,
                seen: false,
                since: Instant::now(),
                asked: false,
            };
            watches.insert(store, watch);
            drop(watches);
            follow(store, &exe, &name);
        }
    });
    Ok(())
}

/// Steam ouvert par une adresse `steam://` montre sa fenêtre : `-silent` l'évite.
fn silent_steam(launch: &Launch, exe: &Path) -> Option<Launch> {
    let Launch::Uri(uri) = launch else {
        return None;
    };
    let id = uri.strip_prefix("steam://rungameid/")?;
    Some(Launch::Exe {
        path: exe.into(),
        args: format!("-silent -applaunch {id}"),
        dir: exe.parent()?.into(),
    })
}

fn follow(store: &'static str, exe: &Path, name: &str) {
    loop {
        thread::sleep(POLL);
        let Some(running) = running() else { continue };
        let mut watches = WATCHES.lock().unwrap();
        let Some(watch) = watches.get_mut(store) else {
            return;
        };
        let game = !running.is_disjoint(&watch.games) || store == "Steam" && steam_game_running();
        let next = watch.next(game, running.contains(name), Instant::now());
        // Un téléchargement ou l'envoi d'une sauvegarde repousse la fermeture jusqu'à sa fin.
        let busy = || downloading(store) || store == "Epic" && !epic_saves_sent();
        if next == Next::Wait || next == Next::Close && busy() {
            continue;
        }
        if next == Next::Close && (store != "Epic" || epic_stays_signed_in()) {
            // Échec sans gravité : le launcher reste ouvert.
            let _ = close(store, exe, name, watch.asked);
            // Epic se cache au lieu de quitter : on le force au tour suivant.
            if store == "Epic" && !watch.asked {
                watch.asked = true;
                continue;
            }
        }
        watches.remove(store);
        return;
    }
}

/// Couvre aussi les jeux lancés depuis Steam lui-même.
fn steam_game_running() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Valve\\Steam")
        .and_then(|k| k.get_value::<u32, _>("RunningAppID"))
        .is_ok_and(|id| id != 0)
}

fn downloading(store: &str) -> bool {
    if store == "Steam" {
        let apps = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam\\Apps");
        return apps.is_ok_and(|apps| {
            apps.enum_keys().flatten().any(|id| {
                apps.open_subkey(id)
                    .and_then(|app| app.get_value::<u32, _>("Updating"))
                    .is_ok_and(|updating| updating != 0)
            })
        });
    }
    // Epic garde ici le manifeste de chaque installation non terminée.
    let data = std::env::var_os("ProgramData").unwrap_or("C:\\ProgramData".into());
    let pending = Path::new(&data).join("Epic\\EpicGamesLauncher\\Data\\Manifests\\Pending");
    fs::read_dir(pending).is_ok_and(|mut files| files.next().is_some())
}

fn epic_file(path: &str) -> Option<String> {
    let data = std::env::var_os("LOCALAPPDATA")?;
    let file = Path::new(&data).join("EpicGamesLauncher\\Saved").join(path);
    Some(String::from_utf8_lossy(&fs::read(file).ok()?).into_owned())
}

/// Sans « Se souvenir de moi », Epic fermé redemande la connexion au jeu suivant.
fn epic_stays_signed_in() -> bool {
    // Le dossier a changé de nom avec les versions d'Epic.
    ["WindowsEditor", "Windows"]
        .iter()
        .find_map(|dir| epic_file(&format!("Config\\{dir}\\GameUserSettings.ini")))
        .is_some_and(|settings| remembered(&settings))
}

fn remembered(settings: &str) -> bool {
    settings
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[RememberMe]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .any(|line| line.eq_ignore_ascii_case("Enable=True"))
}

/// Journal illisible : on ne sait pas, donc on ne ferme pas.
fn epic_saves_sent() -> bool {
    epic_file("Logs\\EpicGamesLauncher.log").is_some_and(|log| saves_sent(&log))
}

/// Chaque envoi commencé dans le journal d'Epic est suivi de sa fin.
fn saves_sent(log: &str) -> bool {
    log.rfind("Cloud Sync: Sync Started") <= log.rfind("Cloud Sync: Exiting Cloud Sync")
}

/// Demande au launcher de se fermer. `force` l'arrête : seulement si aucune sauvegarde n'est
/// en cours, et jamais pour Steam.
fn close(store: &str, exe: &Path, name: &str, force: bool) -> io::Result<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if store == "Steam" {
        Command::new(exe).arg("-shutdown").spawn()?;
    } else {
        Command::new("taskkill")
            .args(["/im", name])
            .args(force.then_some("/f"))
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
    }
    Ok(())
}

pub fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().to_lowercase()
}

/// Noms des programmes du dossier d'un jeu. Un nom suffit : l'anti-triche peut cacher le chemin.
fn programs(dir: &Path) -> HashSet<String> {
    let mut found = HashSet::new();
    let mut dirs: Vec<PathBuf> = vec![dir.into()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = file_name(&entry.path());
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(entry.path());
            } else if name.ends_with(".exe") && !SHARED.contains(&name.as_str()) {
                found.insert(name);
            }
        }
    }
    found
}

/// Noms des programmes en cours, en minuscules. `None` si Windows refuse la liste.
pub fn running() -> Option<HashSet<String>> {
    Some(processes()?.into_values().collect())
}

/// Programmes en cours : numéro et nom en minuscules.
fn processes() -> Option<HashMap<u32, String>> {
    let mut names = HashMap::new();
    // SAFETY: `entry` porte sa taille, et la capture est fermée une seule fois.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            let name = entry.szExeFile.split(|c| *c == 0).next().unwrap_or(&[]);
            let name = String::from_utf16_lossy(name).to_lowercase();
            names.insert(entry.th32ProcessID, name);
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    Some(names).filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closes_only_after_the_game() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let watch = || Watch {
            games: HashSet::new(),
            seen: false,
            since: start,
            asked: false,
        };

        let mut w = watch();
        assert_eq!(w.next(false, false, at(5)), Next::Wait);
        assert_eq!(w.next(false, true, at(300)), Next::Wait);
        assert_eq!(w.next(true, true, at(400)), Next::Wait);
        assert_eq!(w.next(false, true, at(459)), Next::Wait);
        assert_eq!(w.next(false, true, at(460)), Next::Close);

        let mut never_started = watch();
        assert_eq!(never_started.next(false, true, at(1800)), Next::Forget);

        let mut closed_by_player = watch();
        closed_by_player.next(true, true, at(10));
        assert_eq!(closed_by_player.next(false, false, at(15)), Next::Forget);
    }

    #[test]
    fn counts_only_the_time_spent_playing() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let clock = || Clock {
            launched: start,
            last: start,
            seen: None,
        };
        let played = |s| Some(Event::Played(Duration::from_secs(s)));

        let mut c = clock();
        assert_eq!(c.next(false, at(5)), None);
        assert_eq!(c.next(true, at(10)), Some(Event::Started));
        assert_eq!(c.next(true, at(15)), played(5));
        // Redémarrage du jeu, puis mise en veille d'une heure.
        assert_eq!(c.next(false, at(20)), None);
        assert_eq!(c.next(true, at(25)), played(5));
        assert_eq!(c.next(true, at(3625)), played(10));
        assert_eq!(c.next(false, at(3630)), None);
        assert_eq!(c.next(false, at(3640)), Some(Event::Ended));

        assert_eq!(clock().next(false, at(1800)), Some(Event::Ended));
    }

    #[test]
    fn waits_for_epic_saves() {
        let (start, end) = (
            "Cloud Sync: Sync Started for a\n",
            "Cloud Sync: Exiting Cloud Sync - SUCCESS\n",
        );
        assert!(saves_sent(""));
        assert!(!saves_sent(start));
        assert!(saves_sent(&[start, end].concat()));
        assert!(!saves_sent(&[start, end, start].concat()));
    }

    #[test]
    fn reads_whether_epic_stays_signed_in() {
        assert!(remembered(
            "[A]\r\nEnable=False\r\n[RememberMe]\r\nEnable=True\r\nData=x\r\n"
        ));
        assert!(!remembered(
            "[RememberMe]\r\nEnable=False\r\n[A]\r\nEnable=True\r\n"
        ));
        assert!(!remembered(""));
    }

    #[test]
    fn steam_starts_silently() {
        let exe = Path::new("C:\\Steam\\steam.exe");
        let silent = silent_steam(&Launch::Uri("steam://rungameid/730".into()), exe);
        assert!(
            matches!(silent, Some(Launch::Exe { path, args, .. }) if path == exe && args == "-silent -applaunch 730")
        );
        assert_eq!(silent_steam(&Launch::Uri("com.epic://x".into()), exe), None);
    }

    #[test]
    fn finds_programs() {
        let dir = library::test_dir("programs");
        fs::create_dir_all(dir.join("bin")).unwrap();
        for file in [
            "Jeu.exe",
            "bin\\Moteur.EXE",
            "bin\\EpicWebHelper.exe",
            "a.dll",
        ] {
            fs::write(dir.join(file), "").unwrap();
        }
        let expected = ["jeu.exe", "moteur.exe"].map(String::from);
        assert_eq!(programs(&dir), HashSet::from(expected));

        let me = file_name(&std::env::current_exe().unwrap());
        assert!(running().unwrap().contains(&me));
    }
}

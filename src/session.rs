//! Lance un jeu sans montrer son launcher, puis ferme ce launcher si Gamarium l'a ouvert.

use crate::epic;
use crate::library::{self, Found, Launch};
use crate::stores;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetProcessIoCounters, IO_COUNTERS, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const POLL: Duration = Duration::from_secs(5);
/// Laisse au launcher le temps d'envoyer les sauvegardes, et au jeu celui de redémarrer.
const GRACE: Duration = Duration::from_secs(60);
/// Une mise à jour peut retarder l'arrivée du jeu. Ensuite, on ne ferme plus rien.
const START_LIMIT: Duration = Duration::from_secs(30 * 60);
const STEAM_CLOSE_LIMIT: Duration = Duration::from_secs(40);
const RIOT_CLOSE_LIMIT: Duration = Duration::from_secs(20);
/// Laisse au client Riot le temps de se fermer seul.
const RIOT_HIDDEN_GRACE: Duration = Duration::from_secs(4);
/// Un gros jeu met un moment à rendre sa mémoire, même arrêté de force.
const QUIT_LIMIT: Duration = Duration::from_secs(5);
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
    /// « Quitter » n'a pas tout arrêté : la partie continue.
    Stuck,
    Ended,
}

/// Chronomètre d'une partie.
struct Clock {
    launched: Instant,
    /// Attente du jeu, tant qu'il n'est pas apparu.
    limit: Duration,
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
                    None => (self.launched, self.limit),
                };
                (now.duration_since(since) >= limit).then_some(Event::Ended)
            }
        }
    }
}

/// Lance le jeu et suit la partie. `wake` est appelé avant l'envoi de chaque événement.
/// Un envoi dans le canal rendu arrête le jeu de force.
/// `account` : compte Steam ou Riot à connecter d'abord.
pub fn play(
    found: &Found,
    account: Option<String>,
    close_launcher: bool,
    wake: impl Fn(&Event) + Send + 'static,
) -> (Receiver<Event>, Sender<()>) {
    let (sender, receiver) = channel();
    let (quit, asked_to_quit) = channel();
    let found = found.clone();
    thread::spawn(move || {
        let send = |event: Event| tell(&sender, &wake, event);
        // Steam déjà ouvert par le joueur : le changement de compte ne le rend pas à fermer.
        let switched = account.map_or(Ok(false), |login| set_account(&found.id, &login));
        // Un émulateur déjà ouvert avant « Jouer » joue peut-être à autre chose. Le nom compte aussi :
        // Windows redonne vite le numéro d'un programme fermé.
        let before = match found.id.starts_with("rom:") {
            true => processes(),
            false => Some(HashMap::new()),
        };
        let ignored = found.id.starts_with("riot:") && !riot_signed_in();
        let opened = switched.and_then(|reopened| open(&found, close_launcher && !reopened));
        if let Err(e) = opened {
            send(Event::Failed(e));
            return;
        }
        if !send(Event::Opened) {
            return;
        }
        let Some(before) = before else { return };
        if track(&found, before, ignored, START_LIMIT, &asked_to_quit, send)
            && let Some(app) = epic_app(&found.launch)
        {
            epic::send_saves(app);
        }
    });
    (receiver, quit)
}

/// Suit un jeu déjà ouvert, lancé hors de Gamarium.
pub fn join(
    found: &Found,
    wake: impl Fn(&Event) + Send + 'static,
) -> (Receiver<Event>, Sender<()>) {
    let (sender, receiver) = channel();
    let (quit, asked_to_quit) = channel();
    let found = found.clone();
    thread::spawn(move || {
        let send = |event: Event| tell(&sender, &wake, event);
        track(&found, HashMap::new(), false, RESTART, &asked_to_quit, send);
    });
    (receiver, quit)
}

/// Rend faux si Gamarium n'écoute plus.
fn tell(sender: &Sender<Event>, wake: &impl Fn(&Event), event: Event) -> bool {
    let sent = sender.send(event.clone()).is_ok();
    wake(&event);
    sent
}

/// Suit la partie jusqu'à sa fin. Rend vrai si elle est finie, faux si Gamarium n'écoute plus.
/// `before` : programmes à ne pas compter. `ignored` : le client Riot a peut-être oublié le jeu.
fn track(
    found: &Found,
    before: HashMap<u32, String>,
    mut ignored: bool,
    limit: Duration,
    asked_to_quit: &Receiver<()>,
    send: impl Fn(Event) -> bool,
) -> bool {
    let (names, root) = match &found.launch {
        // Le dossier d'une ROM ne contient pas l'émulateur.
        Launch::Exe { path, .. } if found.id.starts_with("rom:") => {
            (HashSet::from([file_name(path)]), path)
        }
        // Sur le Bureau, les autres programmes ne sont pas le jeu.
        Launch::Exe { path, .. } if library::is_shared(&found.install_dir) => {
            (HashSet::from([file_name(path)]), path)
        }
        _ => (programs(&found.install_dir), &found.install_dir),
    };
    let real = fs::canonicalize(root).unwrap_or(root.into());
    let game = || {
        let mut running = processes()?;
        running.retain(|id, name| {
            // « launcher.exe » sert à plusieurs jeux. Un chemin caché par l'anti-triche ne prouve rien.
            names.contains(name)
                && before.get(id) != Some(name)
                && program_path(*id).is_none_or(|path| path.starts_with(&real))
        });
        Some(running.into_keys().collect::<Vec<_>>())
    };
    let now = Instant::now();
    let mut clock = Clock {
        launched: now,
        limit,
        last: now,
        seen: None,
    };
    loop {
        let event = match asked_to_quit.recv_timeout(POLL) {
            Ok(()) if quit_game(game, root) => Some(Event::Ended),
            Ok(()) => Some(Event::Stuck),
            Err(RecvTimeoutError::Timeout) => game().and_then(|ids| {
                // Riot oublie le jeu demandé s'il n'était pas encore connecté : on redemande.
                if ignored && (!ids.is_empty() || riot_signed_in()) {
                    ignored = false;
                    if ids.is_empty() {
                        let _ = library::launch(&found.launch);
                    }
                }
                clock.next(!ids.is_empty(), Instant::now())
            }),
            Err(RecvTimeoutError::Disconnected) => return false,
        };
        let Some(event) = event else { continue };
        let ended = event == Event::Ended;
        let sent = send(event);
        if ended {
            return true;
        }
        if !sent {
            return false;
        }
    }
}

/// Jeux dont on guette l'ouverture : identifiant, puis dossier ou programme. `None` : déjà pris.
static WATCHED: Mutex<Option<Vec<(String, PathBuf)>>> = Mutex::new(None);

pub fn watch(games: Vec<(String, PathBuf)>) {
    *WATCHED.lock().unwrap() = Some(games);
}

/// Annonce chaque jeu qui s'ouvre, même lancé hors de Gamarium.
pub fn listen(wake: impl Fn() + Send + 'static) -> Receiver<String> {
    let (sender, receiver) = channel();
    thread::spawn(move || {
        let mut games: Vec<(String, PathBuf, HashSet<String>)> = Vec::new();
        let mut known = HashMap::new();
        loop {
            if let Some(new) = WATCHED.lock().unwrap().take() {
                let new = new.into_iter().filter_map(|(id, place)| {
                    // Seul l'anti-triche de Riot cache le chemin de ses jeux.
                    let hidden = id.starts_with("riot:").then(|| programs(&place));
                    let place = fs::canonicalize(place).ok()?;
                    Some((id, place, hidden.unwrap_or_default()))
                });
                games = new.collect();
                known.clear();
            }
            let running = processes().unwrap_or_default();
            for (id, name) in &running {
                if known.get(id) == Some(name) || SHARED.contains(&name.as_str()) {
                    continue;
                }
                if let Some(game) = owner(&games, name, program_path(*id).as_deref()) {
                    if sender.send(game.into()).is_err() {
                        return;
                    }
                    wake();
                }
            }
            known = running;
            thread::sleep(POLL);
        }
    });
    receiver
}

/// Jeu à qui est ce programme : celui du dossier le plus précis.
fn owner<'a>(
    games: &'a [(String, PathBuf, HashSet<String>)],
    name: &str,
    path: Option<&Path>,
) -> Option<&'a str> {
    let own = games.iter().filter(|(_, place, hidden)| match path {
        Some(path) => path.starts_with(place),
        None => hidden.contains(name),
    });
    own.max_by_key(|(_, place, _)| place.as_os_str().len())
        .map(|(id, ..)| id.as_str())
}

/// Arrête le jeu de force. Rend faux s'il en reste un programme après `QUIT_LIMIT`.
fn quit_game(game: impl Fn() -> Option<Vec<u32>>, root: &Path) -> bool {
    let root = fs::canonicalize(root).unwrap_or(root.into());
    let asked = Instant::now();
    while asked.elapsed() < QUIT_LIMIT {
        if game().is_some_and(|ids| ids.into_iter().filter(|id| stop(*id, &root)).count() == 0) {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Arrête un programme. Rend faux, sans y toucher, s'il est ailleurs que dans `root` :
/// un nom comme « launcher.exe » sert à plusieurs jeux.
fn stop(id: u32, root: &Path) -> bool {
    // Un chemin caché par l'anti-triche ne prouve rien : le nom suffit alors.
    if program_path(id).is_some_and(|path| !path.starts_with(root)) {
        return false;
    }
    // SAFETY: un numéro disparu donne un accès nul, et l'accès obtenu est fermé une seule fois.
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE, 0, id);
        if !process.is_null() {
            TerminateProcess(process, 1);
            CloseHandle(process);
        }
    }
    true
}

pub fn program_path(id: u32) -> Option<PathBuf> {
    let mut path = [0; 1024];
    let mut len = path.len() as u32;
    // SAFETY: `len` porte la taille du tampon, et l'accès est fermé une seule fois.
    let read = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if process.is_null() {
            return None;
        }
        let read = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(process);
        read
    };
    let path = (read != 0).then(|| OsString::from_wide(&path[..len as usize]))?;
    fs::canonicalize(path).ok()
}

/// Programme Steam en cours : son numéro et les octets lus, écrits et reçus depuis son ouverture.
/// Windows range le réseau dans « autres » : c'est un ordre de grandeur.
pub fn steam_io(name: &str) -> Option<(u32, [u64; 3])> {
    let (id, _) = processes()?.into_iter().find(|(_, n)| n == name)?;
    // SAFETY: `io` ne contient que des nombres, et l'accès est fermé une seule fois.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if process.is_null() {
            return None;
        }
        let mut io: IO_COUNTERS = std::mem::zeroed();
        let read = GetProcessIoCounters(process, &mut io);
        CloseHandle(process);
        let bytes = [
            io.ReadTransferCount,
            io.WriteTransferCount,
            io.OtherTransferCount,
        ];
        (read != 0).then_some((id, bytes))
    }
}

/// Change de compte sans lancer de jeu.
/// `login` vide : le launcher s'ouvre sur la connexion d'un autre compte.
pub fn switch_account(games: &str, login: &str) -> Result<(), String> {
    let was_open = set_account(games, login)?;
    // Rendu comme le joueur l'avait laissé.
    if !was_open && !login.is_empty() {
        return Ok(());
    }
    open_launcher(games)
}

/// Oublie la connexion d'un compte qui n'est pas le compte actuel.
pub fn forget_account(games: &str, login: &str) -> Result<(), String> {
    if games.starts_with("riot:") {
        let dir = stores::riot_dir().ok_or("Le client Riot est introuvable.")?;
        return stores::forget_riot_account(&dir, login);
    }
    let was_open = close_idle_steam("de retirer un compte")?;
    let forgotten = stores::forget_steam_account(login);
    if was_open {
        open_launcher(games)?;
    }
    forgotten
}

fn open_launcher(games: &str) -> Result<(), String> {
    let store = if games.starts_with("riot:") {
        "Riot"
    } else {
        "Steam"
    };
    let path = stores::launcher_exe(store).ok_or(format!("{store} est introuvable."))?;
    let dir = path.parent().unwrap_or(&path).into();
    library::launch(&Launch::Exe {
        path,
        args: String::new(),
        dir,
    })
}

/// `games` : début des identifiants des jeux du launcher. Rend vrai s'il était ouvert.
fn set_account(games: &str, login: &str) -> Result<bool, String> {
    if games.starts_with("riot:") {
        switch_riot(login)
    } else {
        switch_steam(login)
    }
}

/// Ferme Steam s'il est ouvert, puis choisit le compte de sa prochaine ouverture.
/// Rend vrai si Steam était ouvert.
fn switch_steam(login: &str) -> Result<bool, String> {
    let was_open = close_idle_steam("de changer de compte")?;
    stores::set_steam_account(login)?;
    Ok(was_open)
}

/// Comme `close_steam`, mais refuse pendant un téléchargement.
fn close_idle_steam(why: &str) -> Result<bool, String> {
    let open = running().is_some_and(|names| names.contains("steam.exe"));
    if open && downloading("Steam") {
        return Err(format!("Steam télécharge : attends la fin avant {why}."));
    }
    close_steam(why)
}

/// Ferme Steam s'il est ouvert, et attend sa fin. Rend vrai s'il l'était.
pub fn close_steam(why: &str) -> Result<bool, String> {
    let exe = stores::launcher_exe("Steam").ok_or("Steam est introuvable.")?;
    let name = file_name(&exe);
    let open = || running().is_none_or(|names| names.contains(&name));
    let was_open = open();
    if was_open {
        if steam_game_running() {
            return Err(format!("Un jeu Steam est ouvert : ferme-le avant {why}."));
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
    Ok(was_open)
}

/// Ferme le client Riot s'il est ouvert, puis change la connexion qu'il trouvera à son retour.
/// `login` vide : il demandera la connexion d'un nouveau compte.
fn switch_riot(login: &str) -> Result<bool, String> {
    let dir = stores::riot_dir().ok_or("Le client Riot est introuvable.")?;
    let names = running().ok_or("Windows ne donne pas la liste des programmes ouverts.")?;
    let mut games = stores::riot().into_iter().flatten();
    if games.any(|game| !names.is_disjoint(&programs(&game.install_dir))) {
        return Err("Un jeu Riot est ouvert : ferme-le avant de changer de compte.".into());
    }
    let was_open = close_riot(&dir)?;
    stores::set_riot_account(&dir, login)?;
    Ok(was_open)
}

/// Ferme le client Riot s'il est ouvert, et attend sa fin. Rend vrai s'il l'était.
pub fn close_riot(dir: &Path) -> Result<bool, String> {
    let was_open = riot_open();
    let started = Instant::now();
    let mut asked = false;
    while riot_open() {
        if started.elapsed() > RIOT_CLOSE_LIMIT {
            return Err("Quitte le client Riot (icône près de l'horloge), puis réessaie.".into());
        }
        // En train de s'ouvrir, il n'écoute pas encore.
        asked = asked || quit_riot(dir);
        if started.elapsed() > RIOT_HIDDEN_GRACE {
            stop_hidden_riot(dir);
        }
        thread::sleep(Duration::from_millis(300));
    }
    Ok(was_open)
}

/// Fenêtre fermée, Riot reste ouvert en arrière-plan et peut ignorer la demande de fermeture.
/// Il n'est arrêté de force que là : ses jetons sont déjà enregistrés, il les relit au réveil.
fn stop_hidden_riot(dir: &Path) {
    let Some(root) =
        stores::launcher_exe("Riot").and_then(|exe| fs::canonicalize(exe.parent()?).ok())
    else {
        return;
    };
    let mut running = processes().unwrap_or_default();
    running.retain(|_, name| name.starts_with("riotclient"));
    let services = running
        .iter()
        .filter(|(_, n)| *n == "riotclientservices.exe");
    let mut services = services.map(|(id, _)| riot_log(dir, *id)).peekable();
    if services.peek().is_some() && services.all(|log| log.is_some_and(|log| riot_hidden(&log))) {
        for id in running.into_keys() {
            stop(id, &root);
        }
    }
}

/// Journal du client Riot qui porte ce numéro de processus.
fn riot_log(dir: &Path, id: u32) -> Option<String> {
    let logs = fs::read_dir(dir.join("Riot Client\\Logs\\Riot Client Logs")).ok()?;
    let end = format!("_{id}_Riot Client.log");
    let logs = logs.flatten().map(|entry| entry.path());
    // Le nom commence par la date : le dernier est le bon si Windows a repris un ancien numéro.
    let log = logs.filter(|p| p.to_string_lossy().ends_with(&end)).max()?;
    Some(String::from_utf8_lossy(&fs::read(log).ok()?).into_owned())
}

/// Le client annonce chaque changement de mode dans son journal.
fn riot_hidden(log: &str) -> bool {
    let mode = log.rsplit("We are now in ").next().unwrap_or_default();
    mode.starts_with("AppBackground") && !mode.contains("AppBackground: End of MainLoop")
}

fn riot_signed_in() -> bool {
    let answer = stores::riot_dir()
        .and_then(|dir| riot_request(&dir, "GET", "/rso-auth/v1/authorization", ""));
    answer.is_some_and(|(code, _)| code == 200)
}

/// Dans le doute, le client est considéré ouvert.
pub fn riot_open() -> bool {
    running().is_none_or(|names| {
        let mut names = names.iter();
        names.any(|n| n.starts_with("riotclient") || n.starts_with("riot client"))
    })
}

/// Demande par l'adresse locale du client, la seule qui le ferme sans le couper.
fn quit_riot(dir: &Path) -> bool {
    riot_request(dir, "POST", "/process-control/v1/process/quit", "")
        .is_some_and(|(code, _)| code != 0)
}

/// Demande au client Riot ouvert. Rend le code HTTP (0 : pas de réponse) et le texte reçu.
/// `body` : du JSON, ou rien.
pub fn riot_request(dir: &Path, method: &str, path: &str, body: &str) -> Option<(u16, String)> {
    let lock = fs::read_to_string(dir.join("Riot Client\\Config\\lockfile")).ok()?;
    let config = riot_config(&lock, method, path, body)?;
    // Le mot de passe local passe par l'entrée : une ligne de commande est visible de tous.
    let mut curl = Command::new("curl.exe")
        .args(["--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    curl.stdin.take()?.write_all(config.as_bytes()).ok()?;
    let output = curl.wait_with_output().ok()?;
    let output = String::from_utf8_lossy(&output.stdout);
    let (text, code) = output.rsplit_once('\n')?;
    Some((code.trim().parse().ok()?, text.into()))
}

/// Fichier « nom:processus:port:mot de passe:https ».
fn riot_config(lock: &str, method: &str, path: &str, body: &str) -> Option<String> {
    let parts: Vec<&str> = lock.trim().split(':').collect();
    let [_, _, port, password, _] = parts[..] else {
        return None;
    };
    let port: u16 = port.parse().ok()?;
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
    // `insecure` : le client signe lui-même son certificat, et l'adresse ne sort pas de ce PC.
    password.bytes().all(safe).then(|| {
        let mut config = format!(
            "url = \"https://127.0.0.1:{port}{path}\"\nuser = \"riot:{password}\"\n\
             request = {method}\ninsecure\nsilent\nmax-time = 8\nwrite-out = \"\\n%{{http_code}}\"\n"
        );
        if !body.is_empty() {
            let body = body.replace('\\', "\\\\").replace('"', "\\\"");
            config += "header = \"Content-Type: application/json\"\n";
            config += &format!("data = \"{body}\"\n");
        }
        config
    })
}

/// Jeu Epic que Gamarium lance lui-même.
fn epic_app(launch: &Launch) -> Option<&str> {
    match launch {
        Launch::Uri(uri) => uri.strip_prefix(epic::PREFIX),
        Launch::Exe { .. } => None,
    }
}

fn open(found: &Found, close_launcher: bool) -> Result<(), String> {
    if let Some(app) = epic_app(&found.launch) {
        return epic::launch(app);
    }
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
    fn riot_lockfile() {
        let config = |lock: &str| riot_config(lock, "PUT", "/a", r#"{"b":1}"#);
        let good = config("Riot Client:12:5000:aB-_9:https").unwrap();
        assert!(good.contains("https://127.0.0.1:5000/a\"") && good.contains("\"riot:aB-_9\""));
        assert!(good.contains(r#"data = "{\"b\":1}""#));
        assert!(config("Riot Client:12:5000:a\"b:https").is_none());
        assert!(config("vide").is_none());
    }

    #[test]
    fn riot_is_stopped_only_in_background() {
        let full = "1| ALWAYS| App:      We are now in AppFull    \n";
        let hidden =
            "2| ALWAYS| AppBackground:    We are now in AppBackground    \n3| PollJobs()\n";
        let leaving = "4| ALWAYS| AppBackground: End of MainLoop.\n";
        assert!(!riot_hidden(""));
        assert!(!riot_hidden(full));
        assert!(riot_hidden(&[full, hidden].concat()));
        assert!(!riot_hidden(&[full, hidden, leaving].concat()));
        assert!(!riot_hidden(&[full, hidden, leaving, full].concat()));
    }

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
            limit: START_LIMIT,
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
    fn quits_only_the_programs_of_the_game() {
        let dir = library::test_dir("quit");
        let exe = dir.join("launcher.exe");
        fs::copy("C:\\Windows\\System32\\ping.exe", &exe).unwrap();
        let mut child = Command::new(&exe)
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .unwrap();
        let id = child.id();
        let game = || Some(processes()?.into_keys().filter(|i| *i == id).collect());

        let other = library::test_dir("quit-other");
        assert!(quit_game(game, &other));
        assert!(child.try_wait().unwrap().is_none());

        assert!(quit_game(game, &dir));
        assert_eq!(child.wait().unwrap().code(), Some(1));
    }

    #[test]
    fn a_program_belongs_to_the_closest_game() {
        let game = |id: &str, place: &str, hidden: &[&str]| {
            let hidden = hidden.iter().map(|n| n.to_string()).collect();
            (id.to_string(), PathBuf::from(place), hidden)
        };
        let games = [
            game("a", "C:\\Jeux", &[]),
            game("b", "C:\\Jeux\\B", &[]),
            game("riot:v", "C:\\Riot", &["valorant.exe"]),
        ];
        let owner = |name: &str, path: Option<&str>| owner(&games, name, path.map(Path::new));
        assert_eq!(owner("x.exe", Some("C:\\Jeux\\B\\x.exe")), Some("b"));
        assert_eq!(owner("x.exe", Some("C:\\Jeux\\Bis\\x.exe")), Some("a"));
        assert_eq!(owner("valorant.exe", None), Some("riot:v"));
        // Même nom, mais ailleurs : pas le jeu.
        assert_eq!(owner("valorant.exe", Some("D:\\valorant.exe")), None);
        assert_eq!(owner("x.exe", None), None);
    }

    /// Vrai programme ouvert hors de Gamarium : annoncé, compté, puis fini.
    #[test]
    fn joins_a_game_opened_elsewhere() {
        let dir = library::test_dir("join");
        let exe = dir.join("jeu.exe");
        fs::copy("C:\\Windows\\System32\\ping.exe", &exe).unwrap();
        let found = Found {
            id: "steam:1".into(),
            name: "Jeu".into(),
            install_dir: dir.clone(),
            launch: Launch::Uri(String::new()),
            cover: None,
            hero: None,
            icon: None,
            playtime: None,
            store_played: None,
        };
        let mut child = Command::new(&exe)
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        watch(vec![(found.id.clone(), dir)]);
        let wait = Duration::from_secs(20);
        assert_eq!(listen(|| ()).recv_timeout(wait).unwrap(), "steam:1");
        let (events, quit) = join(&found, |_| ());
        assert_eq!(events.recv_timeout(wait), Ok(Event::Started));
        assert!(matches!(events.recv_timeout(wait), Ok(Event::Played(_))));
        quit.send(()).unwrap();
        assert_eq!(events.recv_timeout(wait), Ok(Event::Ended));
        assert_eq!(child.wait().unwrap().code(), Some(1));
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

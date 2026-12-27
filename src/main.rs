#![windows_subsystem = "windows"]

mod banners;
mod covers;
mod downloads;
mod emulation;
mod epic;
mod gifts;
mod gog;
mod journal;
mod library;
mod mapping;
mod noel;
mod pad;
mod padkeys;
mod padview;
mod riot;
mod rom_icon;
mod roulette;
mod session;
mod steam;
mod stores;
mod theme;
mod tidy;
mod tuning;

use covers::Covers;
use eframe::egui::{
    self, Align2, Color32, FontId, Frame, Rect, Response, RichText, Role, Sense, Stroke,
    StrokeKind, TextWrapMode, TextureHandle, Ui, WidgetText, pos2, vec2,
};
use emulation::Preset;
use library::{Emulator, Found, Game, Launch, Library, MANUAL, Scan, Sort};
use roulette::{Pool, Roulette};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};
use std::{fs, thread};
use theme::Theme;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, IsIconic, SW_MINIMIZE, SW_RESTORE,
    SetForegroundWindow, ShowWindow, ShowWindowAsync,
};

const DISCORD: &str = "https://discord.gg/u7thkYxHq4";
const COVER_PIXELS: u32 = 600;
/// Si petite qu'agrandie, elle devient un fond flou.
const BACKDROP_PIXELS: u32 = 16;
const BACKGROUND_PIXELS: u32 = 2560;
const HERO_PIXELS: u32 = 2560;
const ICON_PIXELS: u32 = 128;
const SMALL_ICON_PIXELS: u32 = 48;
const TILE_PIXELS: u32 = 400;
const ROW_HEIGHT: f32 = 32.0;
const EMULATOR_WIDTH: f32 = 720.0;
const FIELD_WIDTH: f32 = 420.0;
const FIELD_HEIGHT: f32 = 34.0;
const BUTTON_HEIGHT: f32 = 38.0;
/// Secondes du fondu à l'arrivée sur une page.
const FADE: f64 = 0.18;
/// Délai pendant lequel « Jouer » reste bloqué si le jeu n'est pas encore apparu.
const LAUNCHING: Duration = Duration::from_secs(30);
/// Secondes laissées au second clic d'un double-clic sur une affiche.
const DOUBLE_CLICK: f64 = 0.4;
const SECTIONS: [&str; 3] = ["FAVORIS", "TOUS LES JEUX", "JEUX NON INSTALLÉS"];

#[derive(PartialEq)]
enum Show {
    All,
    Hidden,
    /// Une liste du joueur.
    List(String),
}

/// Partie en cours, lancée depuis Gamarium ou non.
struct Playing {
    id: String,
    events: Receiver<session::Event>,
    quit: Sender<()>,
    started: bool,
    /// Heure d'apparition du jeu.
    at: u64,
    /// Lancement accepté par Windows. Avant, Steam ou Riot change peut-être de compte.
    opened: Option<Instant>,
}

/// Affiche ou bouton à sélectionner pour le clavier et la manette.
enum Focus {
    None,
    First,
    Game(String),
}

#[derive(Clone, PartialEq)]
enum Page {
    Setup,
    Library,
    Game(String),
    Downloads,
    Gifts,
    Journal,
    Roulette,
    Settings,
}

/// Ligne de la liste de gauche.
#[derive(Clone, Copy)]
enum Line {
    /// Titre « PLATEFORMES » ou « ÉMULATEURS ».
    Title(&'static str),
    /// Indice de la plateforme.
    Source(usize),
    /// Indice de la liste du joueur.
    List(usize),
    /// Accès aux jeux masqués.
    Hidden,
    Header(usize),
    Game(usize),
}

/// Plateforme en train d'être déplacée à la souris.
struct Dragged(String);

enum RowIcon {
    None,
    Glyph(&'static str),
    /// Téléchargement, avec la part déjà faite.
    Ring(f32),
    Image(Option<TextureHandle>),
}

struct App {
    data_dir: PathBuf,
    library: Library,
    theme: Theme,
    themes: Vec<(String, Theme)>,
    launchers: HashMap<String, PathBuf>,
    covers: Covers,
    scan: Option<Receiver<Vec<Scan>>>,
    /// Images cherchées en ligne après l'analyse.
    images: Option<Receiver<Vec<Scan>>>,
    playing: Vec<Playing>,
    /// Jeux qui viennent de s'ouvrir, même hors de Gamarium.
    seen: Receiver<String>,
    /// Place prise par chaque jeu, mesurée après l'analyse.
    sizes: Option<Receiver<HashMap<String, u64>>>,
    /// Jeux offerts par Epic, demande en cours et heure de la dernière.
    gifts: Vec<gifts::Gift>,
    gifts_coming: Option<Receiver<Vec<gifts::Gift>>>,
    gifts_asked: Option<Instant>,
    /// Installation ou désinstallation en cours, Epic, Steam, Riot ou GOG.
    job: Option<epic::Job>,
    /// Téléchargements arrêtés par « Pause ».
    paused: Vec<epic::Job>,
    /// Fermeture demandée : Gamarium attend que Steam ou Riot ait arrêté son téléchargement.
    closing: bool,
    /// Dossiers des installations Epic pas finies, par jeu.
    partials: HashMap<String, PathBuf>,
    /// Jeux GOG installés par Gamarium.
    gog: Vec<String>,
    /// Installation dont l'arrêt attend un choix : garder ou effacer les fichiers.
    stopping: Option<String>,
    /// Jeux installés depuis l'ouverture de Gamarium, avec l'heure.
    finished: Vec<(String, u64)>,
    /// Secondes de jeu pas encore enregistrées.
    unsaved: u64,
    /// Comptes Steam et Riot connectés sur ce PC.
    accounts: Vec<stores::Account>,
    /// Changement de compte en cours : début des identifiants des jeux, et sa fin.
    switching: Option<(&'static str, Receiver<Result<(), String>>)>,
    pad: Receiver<egui::Key>,
    focus: Focus,
    /// Un champ de texte avait la saisie à l'image précédente.
    typing: bool,
    /// Heure d'ouverture d'une page par un clic sur une affiche.
    opened_at: f64,
    /// Émulateurs dont le retrait attend une confirmation.
    dropping: Option<String>,
    page: Page,
    /// Page affichée à l'image d'avant, et heure de son arrivée.
    shown: (Page, f64),
    roulette: Option<Roulette>,
    /// Année et mois ouverts dans le carnet.
    month: (i32, u32),
    /// Capture demandée par « Copier l'image », et zone à garder.
    snapshot: Option<(Receiver<std::sync::Arc<egui::ColorImage>>, Rect)>,
    copied_at: f64,
    search: String,
    show: Show,
    source: Option<String>,
    messages: Vec<String>,
    /// Copie de travail des émulateurs, appliquée par « Enregistrer », gardée d'une page à l'autre.
    draft: Vec<Emulator>,
    /// Émulateur de `draft` dont les réglages sont dépliés.
    open_emulator: Option<usize>,
    /// Émulateurs trouvés sur ce PC.
    detected: Vec<(&'static Preset, PathBuf)>,
    detection: Option<Receiver<Vec<(&'static Preset, PathBuf)>>>,
    /// Icônes officielles, par nom d'émulateur.
    icons: HashMap<&'static str, TextureHandle>,
    discord: Option<TextureHandle>,
    /// Jeu ajouté à la main, ouvert dans la fenêtre de saisie.
    editing: Option<Found>,
    /// Identifiant du jeu renommé et nom en cours de saisie.
    renaming: Option<(String, String)>,
    /// Jeu dont on choisit les listes, et nom de la nouvelle liste.
    listing: Option<(String, String)>,
    /// Jeu à installer (identifiant, nom) et dossier proposé.
    installing: Option<(String, String, PathBuf)>,
    /// Émulateur dont la fenêtre de réglages est ouverte.
    tuning: Option<Emulator>,
    /// « Personnalisé » choisi, même si les valeurs sont encore celles d'un profil.
    tuning_custom: bool,
    /// Onglet « Touches » de cette fenêtre, et touche attendue.
    tuning_keys: bool,
    capture: Option<mapping::Capture>,
    /// Onglet « Manette » des touches, pour un émulateur qui accepte aussi le clavier.
    pad_tab: bool,
    /// Manette dessinée. `None` : pas à l'écran.
    pad_view: Option<padview::State>,
    /// Jeu PC dont on règle la manette.
    pad_game: Option<String>,
    /// Rangement proposé, un résultat par émulateur.
    tidying: Option<Vec<(String, Result<tidy::Plan, String>)>>,
    /// Rangement en cours.
    moving: Option<Receiver<Vec<(tidy::Plan, Result<(), String>)>>>,
    /// Jeu à retirer en fin d'image : les listes en cours d'affichage gardent des indices.
    removing: Option<String>,
}

/// Une seule fenêtre par dossier de données : deux s'écraseraient la bibliothèque.
/// `None` : Gamarium est déjà ouvert. Le verrou tient tant que le fichier reste ouvert.
fn lock() -> Option<Option<fs::File>> {
    let file = data_dir().ok().and_then(|dir| {
        fs::create_dir_all(&dir).ok()?;
        fs::File::create(dir.join("gamarium.lock")).ok()
    });
    match file.as_ref().map(fs::File::try_lock) {
        Some(Err(fs::TryLockError::WouldBlock)) => None,
        _ => Some(file),
    }
}

/// Fenêtres de Gamarium. La classe écarte un dossier « Gamarium » ouvert dans l'explorateur.
fn windows() -> Vec<HWND> {
    let wide = |s: &str| OsStr::new(s).encode_wide().chain([0]).collect::<Vec<u16>>();
    let (class, title) = (wide("Window Class"), wide("Gamarium"));
    let none = std::ptr::null_mut();
    // SAFETY: les deux chaînes finissent par un zéro et vivent plus longtemps que l'itérateur.
    let next = |after| unsafe { FindWindowExW(none, after, class.as_ptr(), title.as_ptr()) };
    let found = |window: HWND| (!window.is_null()).then_some(window);
    std::iter::successors(found(next(none)), |w| found(next(*w))).collect()
}

/// Réduit ou rouvre notre fenêtre par Windows : une fenêtre réduite ne reçoit pas toujours les
/// demandes d'egui, et resterait réduite après la partie.
fn minimize(yes: bool) {
    for window in windows() {
        let mut process = 0;
        // SAFETY: une fenêtre fermée entre-temps est ignorée par Windows.
        unsafe {
            GetWindowThreadProcessId(window, &mut process);
            if process == std::process::id() && (IsIconic(window) != 0) != yes {
                ShowWindowAsync(window, if yes { SW_MINIMIZE } else { SW_RESTORE });
            }
        }
    }
}

fn show_open_window() {
    let Some(&window) = windows().first() else {
        return;
    };
    // SAFETY: une fenêtre fermée entre-temps est ignorée par Windows.
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindow(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
    }
}

fn main() -> eframe::Result {
    let Some(_lock) = lock() else {
        show_open_window();
        return Ok(());
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 760.0])
            .with_min_inner_size([760.0, 420.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Gamarium",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)?))),
    );
    if let Err(e) = &result {
        rfd::MessageDialog::new()
            .set_title("Gamarium")
            .set_description(format!("Démarrage impossible : {e}"))
            .show();
    }
    result
}

/// `GAMARIUM_DATA` permet une bibliothèque portable ou de test.
fn data_dir() -> Result<PathBuf, String> {
    std::env::var_os("GAMARIUM_DATA")
        .map(PathBuf::from)
        .or_else(|| Some(Path::new(&std::env::var_os("APPDATA")?).join("Gamarium")))
        .ok_or_else(|| "variable APPDATA absente".into())
}

impl App {
    fn new(ctx: &egui::Context) -> Result<Self, String> {
        let data_dir = data_dir()?;
        let themes_dir = data_dir.join("themes");
        theme::install(&themes_dir).map_err(|e| format!("{} : {e}", themes_dir.display()))?;
        let (mut library, warning) = Library::load(&data_dir.join("library.json"))?;
        // Vide au premier lancement, ou thème disparu.
        if !theme::list(&themes_dir).contains(&library.theme) {
            library.theme = theme::DEFAULT.into();
        }
        let page = if library.configured {
            Page::Library
        } else {
            Page::Setup
        };
        let launchers = stores::STORES
            .into_iter()
            .filter_map(|s| Some((s.to_string(), stores::launcher_exe(s)?)))
            .collect();
        let mut app = Self {
            data_dir,
            library,
            theme: Theme::default(),
            themes: Vec::new(),
            covers: Covers::new(ctx.clone()),
            scan: None,
            images: None,
            playing: Vec::new(),
            seen: {
                let ctx = ctx.clone();
                session::listen(move || ctx.request_repaint())
            },
            sizes: None,
            gifts: Vec::new(),
            gifts_coming: None,
            gifts_asked: None,
            job: None,
            paused: Vec::new(),
            closing: false,
            partials: epic::partials(),
            gog: gog::installed().into_keys().collect(),
            stopping: None,
            finished: Vec::new(),
            unsaved: 0,
            accounts: Vec::new(),
            switching: None,
            pad: {
                padkeys::listen();
                pad::listen(ctx.clone())
            },
            focus: Focus::None,
            typing: false,
            opened_at: f64::NEG_INFINITY,
            dropping: None,
            shown: (page.clone(), f64::NEG_INFINITY),
            page,
            roulette: None,
            month: journal::today().month(),
            snapshot: None,
            copied_at: f64::NEG_INFINITY,
            launchers,
            search: String::new(),
            show: Show::All,
            source: None,
            messages: warning.into_iter().collect(),
            draft: Vec::new(),
            open_emulator: None,
            detected: Vec::new(),
            detection: None,
            icons: emulation::PRESETS
                .iter()
                .filter_map(|p| {
                    let icon = covers::embedded(p.icon)?;
                    Some((p.name, ctx.load_texture(p.name, icon, Default::default())))
                })
                .collect(),
            discord: covers::embedded(include_bytes!("../assets/discord.png"))
                .map(|icon| ctx.load_texture("Discord", icon, Default::default())),
            editing: None,
            renaming: None,
            listing: None,
            installing: None,
            tuning: None,
            tuning_custom: false,
            tuning_keys: false,
            capture: None,
            pad_tab: true,
            pad_view: None,
            pad_game: None,
            tidying: None,
            moving: None,
            removing: None,
        };
        app.draft = app.library.emulators.clone();
        app.load_theme(ctx);
        app.start_scan(ctx);
        app.refresh_gifts(ctx);
        Ok(app)
    }

    fn themes_dir(&self) -> PathBuf {
        self.data_dir.join("themes")
    }

    fn report(&mut self, result: Result<(), String>) {
        self.messages.extend(result.err());
    }

    fn save(&mut self) {
        let result = self.library.save(&self.data_dir.join("library.json"));
        self.report(result);
    }

    fn load_theme(&mut self, ctx: &egui::Context) {
        let dir = self.themes_dir();
        self.themes.clear();
        for name in theme::list(&dir) {
            match Theme::load(&dir, &name) {
                Ok(theme) => self.themes.push((name, theme)),
                Err(e) => self.messages.push(e),
            }
        }
        let current = self.themes.iter().find(|(n, _)| *n == self.library.theme);
        self.theme = current.map(|(_, t)| t.clone()).unwrap_or_default();
        let result = self.theme.apply(ctx);
        self.report(result);
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        /// Deux analyses qui téléchargent en même temps se gêneraient.
        static DOWNLOADS: Mutex<()> = Mutex::new(());
        let (sender, receiver) = channel();
        let (images_sender, images_receiver) = channel();
        let (emulators, ctx) = (self.library.emulators.clone(), ctx.clone());
        let manual = self.library.manual();
        let images = self.data_dir.join("epic");
        thread::spawn(move || {
            let scan = |offline: bool| {
                stores::OFFLINE.set(offline);
                let mut scans = stores::scan_all(&images);
                scans.extend(emulators.iter().map(emulation::scan));
                scans.push(manual.clone());
                banners::fill(&mut scans, &images);
                scans
            };
            // Les jeux d'abord : un serveur lent ne retarde que les images.
            let _ = sender.send(scan(true));
            ctx.request_repaint();
            let _guard = DOWNLOADS.lock();
            let _ = images_sender.send(scan(false));
            ctx.request_repaint();
            // Un jeu acheté depuis apparaît à l'analyse suivante.
            epic::refresh();
            gog::refresh();
        });
        self.scan = Some(receiver);
        self.images = Some(images_receiver);
    }

    fn finish_images(&mut self) {
        // Pas avant les jeux eux-mêmes.
        if self.scan.is_some() {
            return;
        }
        let Some(receiver) = &self.images else { return };
        match receiver.try_recv() {
            Ok(scans) => {
                self.library.set_images(scans);
                self.save();
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {}
        }
        self.images = None;
    }

    fn finish_scan(&mut self, ctx: &egui::Context) {
        let Some(receiver) = &self.scan else { return };
        match receiver.try_recv() {
            Ok(scans) => {
                for error in self.library.apply(scans) {
                    if !self.messages.contains(&error) {
                        self.messages.push(error);
                    }
                }
                self.accounts = stores::accounts();
                self.save();
                self.follow_places(ctx);
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => self.messages.push("L'analyse a échoué.".into()),
        }
        self.scan = None;
    }

    /// Guette l'ouverture des jeux installés, et mesure leur place.
    fn follow_places(&mut self, ctx: &egui::Context) {
        /// Wallpaper Engine tourne en permanence : ce n'est pas une partie.
        const ALWAYS_OPEN: &str = "steam:431960";
        let places = self.library.places();
        // Un émulateur ouvert à la main ne dit pas à quel jeu il joue.
        let watched = places.iter();
        let watched = watched.filter(|(id, _)| !id.starts_with("rom:") && id != ALWAYS_OPEN);
        session::watch(watched.cloned().collect());
        let (sender, receiver) = channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let sizes = places.into_iter();
            let sizes = sizes.filter_map(|(id, place)| Some((id, library::size(&place)?)));
            let _ = sender.send(sizes.collect());
            ctx.request_repaint();
        });
        self.sizes = Some(receiver);
    }

    fn finish_sizes(&mut self) {
        let Some(result) = self.sizes.as_ref().map(|r| r.try_recv()) else {
            return;
        };
        match result {
            Ok(mut sizes) => {
                for game in &mut self.library.games {
                    game.size = sizes.remove(&game.found.id);
                }
                self.save();
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {}
        }
        self.sizes = None;
    }

    fn start_detection(&mut self, ctx: &egui::Context) {
        let (sender, receiver) = channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = sender.send(emulation::detect());
            ctx.request_repaint();
        });
        self.detection = Some(receiver);
    }

    fn finish_detection(&mut self) {
        let Some(receiver) = &self.detection else {
            return;
        };
        match receiver.try_recv() {
            Ok(detected) => self.detected = detected,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.messages
                    .push("La recherche d'émulateurs a échoué.".into());
            }
        }
        self.detection = None;
        // Émulateur ajouté avant d'être installé : son programme est maintenant connu.
        for emulator in &mut self.draft {
            if emulator.exe.as_os_str().is_empty()
                && let Some((_, exe)) = self.detected.iter().find(|(p, _)| p.name == emulator.name)
            {
                emulator.exe = exe.clone();
            }
        }
    }

    fn game_mut(&mut self, id: &str) -> Option<&mut Game> {
        self.library.games.iter_mut().find(|g| g.found.id == id)
    }

    /// `account` : compte Steam ou Riot à connecter d'abord. `None` garde le compte actuel.
    fn play(&mut self, ctx: &egui::Context, id: &str, account: Option<String>) {
        if self.play_state(id).is_some() {
            return;
        }
        if self.switches(id) {
            let text = "Changement de compte en cours : attends la fin.";
            return self.messages.push(text.into());
        }
        let close_launcher = !self.library.keep_launchers;
        let stay_open = self.library.stay_open;
        let Some(game) = self.game_mut(id).filter(|g| g.installed) else {
            return;
        };
        let wake = ctx.clone();
        let (events, quit) = session::play(&game.found, account, close_launcher, move |event| {
            match event {
                session::Event::Started if !stay_open => minimize(true),
                session::Event::Ended if !stay_open => minimize(false),
                _ => {}
            }
            wake.request_repaint();
        });
        self.playing.retain(|p| p.id != id);
        // Un émulateur ne dit pas à quel jeu il joue : son temps ne va qu'au dernier lancé.
        let emulator = |id: &str| {
            let games = &self.library.games;
            let game = games.iter().find(|g| g.is_rom() && g.found.id == id)?;
            match &game.found.launch {
                Launch::Exe { path, .. } => Some(path.clone()),
                Launch::Uri(_) => None,
            }
        };
        if let Some(exe) = emulator(id) {
            self.playing
                .retain(|p| emulator(&p.id).as_ref() != Some(&exe));
        }
        self.playing.push(Playing {
            id: id.into(),
            events,
            quit,
            started: false,
            at: 0,
            opened: None,
        });
        self.follow_pad_keys();
    }

    /// Jeux ouverts hors de Gamarium, ou déjà ouverts quand il a démarré.
    fn join_games(&mut self, ctx: &egui::Context) {
        while let Ok(id) = self.seen.try_recv() {
            // Une installation ouvre parfois un programme du jeu.
            let known = self.playing.iter().any(|p| p.id == id)
                || self.job.as_ref().is_some_and(|j| j.id == id);
            let game = self.library.games.iter().find(|g| g.found.id == id);
            let Some(game) = game.filter(|g| g.installed && !known) else {
                continue;
            };
            let wake = ctx.clone();
            let (events, quit) = session::join(&game.found, move |_| wake.request_repaint());
            self.playing.push(Playing {
                id,
                events,
                quit,
                started: false,
                at: 0,
                opened: Some(Instant::now()),
            });
            self.follow_pad_keys();
        }
    }

    /// Le launcher de ce jeu change de compte.
    fn switches(&self, id: &str) -> bool {
        let switching = self.switching.as_ref();
        switching.is_some_and(|(games, _)| id.starts_with(games))
    }

    /// `change` : `session::switch_account` ou `session::forget_account`.
    fn change_account(
        &mut self,
        ctx: &egui::Context,
        games: &'static str,
        login: String,
        change: fn(&str, &str) -> Result<(), String>,
    ) {
        let (sender, receiver) = channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = sender.send(change(games, &login));
            ctx.request_repaint();
        });
        self.switching = Some((games, receiver));
    }

    fn finish_switch(&mut self) {
        let Some((_, receiver)) = &self.switching else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => self.report(result),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.messages
                    .push("Le changement de compte a échoué.".into());
            }
        }
        self.switching = None;
        self.accounts = stores::accounts();
    }

    /// La manette suit la dernière partie lancée qui a des touches.
    fn follow_pad_keys(&self) {
        let games = self.playing.iter().rev().filter_map(|p| {
            let mut games = self.library.games.iter();
            games.find(|g| g.found.id == p.id && !g.pad_keys.is_empty())
        });
        let mut games = games.map(|g| (g.found.install_dir.clone(), g.pad_keys.clone()));
        padkeys::follow(games.next());
    }

    /// Texte de « Jouer » pendant une partie. Un jeu jamais apparu peut être relancé.
    fn play_state(&self, id: &str) -> Option<&'static str> {
        let playing = self.playing.iter().find(|p| p.id == id)?;
        if playing.started {
            return Some("Quitter");
        }
        let late = playing.opened.is_some_and(|at| at.elapsed() >= LAUNCHING);
        (!late).then_some("Lancement…")
    }

    fn follow_games(&mut self, ctx: &egui::Context) {
        let mut playing = std::mem::take(&mut self.playing);
        let mut ended = false;
        playing.retain_mut(|p| {
            loop {
                match p.events.try_recv() {
                    Ok(session::Event::Opened) => {
                        p.opened = Some(Instant::now());
                        ctx.request_repaint_after(LAUNCHING);
                        self.accounts = stores::accounts();
                        if let Some(game) = self.game_mut(&p.id) {
                            game.last_played = Some(library::now());
                        }
                        self.save();
                    }
                    Ok(session::Event::Failed(e)) => {
                        if e == epic::OUTDATED {
                            self.start_job(ctx, &p.id, epic::Task::Update);
                        } else if e == epic::SIGNED_OUT {
                            self.start_job(ctx, &p.id, epic::Task::Login);
                        }
                        self.messages.push(e);
                        return false;
                    }
                    Ok(session::Event::Started) => {
                        p.started = true;
                        p.at = library::now();
                        if let Some(game) = self.game_mut(&p.id) {
                            game.last_played = Some(p.at);
                        }
                        // Un nouveau compte Riot n'est connu qu'une fois connecté.
                        self.accounts = stores::accounts();
                    }
                    Ok(session::Event::Stuck) => self
                        .messages
                        .push("Le jeu refuse de se fermer : ferme-le toi-même.".into()),
                    Ok(session::Event::Played(time)) => {
                        if let Some(game) = self.game_mut(&p.id) {
                            game.counted += time.as_secs();
                            journal::add(&mut game.sessions, p.at, time.as_secs());
                            self.unsaved += time.as_secs();
                        }
                    }
                    Err(TryRecvError::Empty) => return true,
                    Ok(session::Event::Ended) | Err(TryRecvError::Disconnected) => {
                        ended = true;
                        return false;
                    }
                }
            }
        });
        self.playing = playing;
        if ended {
            self.follow_pad_keys();
        }
        // Une coupure de courant ne fait perdre qu'une minute.
        if self.unsaved >= 60 || ended && self.unsaved > 0 {
            self.unsaved = 0;
            self.save();
        }
    }

    fn start_job(&mut self, ctx: &egui::Context, id: &str, task: epic::Task) {
        if self.job.is_some() {
            let text = "Un jeu est déjà en cours d'installation : attends la fin.";
            return self.messages.push(text.into());
        }
        let ctx = ctx.clone();
        let before = self.paused.iter().position(|p| p.id == id);
        let before = before.and_then(|i| self.paused.remove(i).progress);
        let wake = move || ctx.request_repaint();
        self.job = Some(epic::Job::start(id, task, before, wake));
    }

    fn follow_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &mut self.job else { return };
        let message = loop {
            match job.steps.try_recv() {
                Ok(epic::Step::State(state)) => {
                    job.state = state;
                    // Le joueur est dans son navigateur : on lui montre que son code est pris.
                    if job.login.take().is_some() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                }
                Ok(epic::Step::Refused(why)) => {
                    (job.paused, job.discard, self.closing) = (false, false, false);
                    self.messages.push(why);
                }
                Ok(epic::Step::Progress(progress)) => {
                    job.progress = Some(progress);
                    job.state.clear();
                }
                Ok(epic::Step::Login { expired }) => job.login = Some(expired),
                Ok(epic::Step::Done(message)) => break message,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => break Some("L'opération a échoué.".into()),
            }
        };
        self.partials = epic::partials();
        self.gog = gog::installed().into_keys().collect();
        if job.discard {
            let id = job.id.clone();
            self.job = None;
            return self.start_job(ctx, &id, epic::Task::Discard);
        }
        if job.paused {
            self.paused.extend(self.job.take());
            return;
        }
        if message.is_none() && job.is_download() {
            self.finished.insert(0, (job.id.clone(), library::now()));
        }
        self.job = None;
        self.messages.extend(message);
        self.start_scan(ctx);
    }

    fn login_window(&mut self, ctx: &egui::Context) {
        let Some((job, expired)) = self.job.as_ref().and_then(|j| Some((j, j.login?))) else {
            return;
        };
        egui::Modal::new(egui::Id::unique("connexion")).show(ctx, |ui| {
            ui.set_width(460.0);
            let gog = job.id.starts_with("gog:");
            let store = if gog { "GOG" } else { "Epic" };
            ui.label(RichText::new(format!("Connexion à {store}")).font(self.bold(1.4)));
            ui.add_space(8.0);
            if expired {
                let text = "Ce code a expiré. Recharge la page (F5), puis refais l'étape 2.";
                ui.label(RichText::new(text).strong());
                ui.add_space(8.0);
            }
            ui.label("1.  Connecte-toi sur la page ouverte dans ton navigateur.");
            ui.label(match gog {
                true => "2.  Une page presque vide s'affiche : copie son adresse, avec Ctrl+L, puis Ctrl+C.",
                false => "2.  Une page avec quelques lignes de code s'affiche : fais Ctrl+A, puis Ctrl+C.",
            });
            ui.label("3.  C'est tout : Gamarium continue tout seul.");
            ui.add_space(8.0);
            ui.label(format!(
                "Ne montre cette page à personne : son code ouvre ton compte {store}."
            ));
            ui.add_space(8.0);
            if ui.button("Annuler").clicked() {
                job.stop();
            }
        });
    }

    /// Propose un dossier tout prêt, comme le launcher Epic.
    fn install_window(&mut self, ctx: &egui::Context) {
        let Some((id, name, mut dir)) = self.installing.take() else {
            return;
        };
        let (mut install, mut cancel) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("installer")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new(format!("Installer {name}")).font(self.bold(1.4)));
            ui.add_space(8.0);
            ui.label("Emplacement");
            if id.starts_with("steam:") {
                // Steam n'accepte que ses propres dossiers.
                for library in stores::steam_libraries() {
                    let label = library.display().to_string();
                    ui.radio_value(&mut dir, library, label);
                }
                ui.label("Steam se ferme, puis se rouvre caché pour télécharger.");
            } else {
                if path_button(ui, &dir).clicked()
                    && let Some(picked) = rfd::FileDialog::new().set_directory(&dir).pick_folder()
                {
                    dir = picked;
                }
                ui.label("Clique dessus pour changer. Le jeu aura son propre dossier dedans.");
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                install = ui.add(self.accent_button("Installer")).clicked();
                cancel = ui.button("Annuler").clicked();
            });
        });
        if install {
            if let Err(e) = epic::check_writable(&dir) {
                let why = match e.kind() {
                    std::io::ErrorKind::PermissionDenied => {
                        "Windows protège ce dossier. Choisis-en un autre.".into()
                    }
                    _ => e.to_string(),
                };
                let text = format!("Impossible d'installer dans {} : {why}", dir.display());
                return self.messages.push(text);
            }
            if id.starts_with("epic:") {
                self.library.epic_dir = dir.clone();
                self.save();
            } else if id.starts_with("gog:") {
                self.library.gog_dir = dir.clone();
                self.save();
            }
            self.start_job(ctx, &id, epic::Task::Install(dir));
        } else if !cancel && !modal.should_close() {
            self.installing = Some((id, name, dir));
        }
    }

    /// Arrêter une installation : garder ses fichiers pour plus tard, ou les effacer.
    fn stop_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.stopping.take() else {
            return;
        };
        // Fini pendant que la fenêtre était ouverte : plus rien à arrêter.
        let Some(job) = self.transfers().find(|j| j.id == id) else {
            return;
        };
        let size = downloads::size_text(job.progress.as_ref().map_or(0.0, |p| p.done));
        let running = self.job.as_ref().is_some_and(|j| j.id == id);
        let (mut discard, mut keep, mut cancel) = (false, false, false);
        let modal = egui::Modal::new(egui::Id::unique("arreter")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new("Arrêter l'installation ?").font(self.bold(1.4)));
            ui.add_space(8.0);
            ui.label(format!("Déjà téléchargé : {size}."));
            ui.label("Si tu gardes les fichiers, tu pourras reprendre plus tard, mais ils prennent de la place.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                discard = ui.add(self.accent_button("Effacer les fichiers")).clicked();
                keep = ui.button("Garder les fichiers").clicked();
                cancel = ui.button("Annuler").clicked();
            });
        });
        if (discard || keep) && running {
            if let Some(job) = &mut self.job {
                job.discard = discard;
                job.stop();
            }
        } else if discard {
            self.start_job(ctx, &id, epic::Task::Discard);
        } else if keep {
            self.paused.retain(|p| p.id != id);
        } else if !cancel && !modal.should_close() {
            self.stopping = Some(id);
        }
    }

    /// Dossier proposé pour un jeu que Gamarium sait installer lui-même.
    fn default_dir(&self, id: &str) -> Option<PathBuf> {
        match id.split_once(':')?.0 {
            "epic" if self.library.epic_dir.as_os_str().is_empty() => Some(epic::default_dir()),
            "epic" => Some(self.library.epic_dir.clone()),
            "gog" if self.library.gog_dir.as_os_str().is_empty() => Some(gog::default_dir()),
            "gog" => Some(self.library.gog_dir.clone()),
            "steam" => stores::steam_libraries().into_iter().next(),
            "riot" => stores::riot_root(),
            _ => None,
        }
    }

    fn uninstall(&mut self, ctx: &egui::Context, id: &str, game: &Game) {
        if let Some(app) = id.strip_prefix("steam:") {
            // Steam demande lui-même la confirmation.
            let uri = format!("steam://uninstall/{app}");
            return self.report(library::launch(&library::Launch::Uri(uri)));
        }
        let dir = game.found.install_dir.clone();
        let saves = match id.starts_with("gog:") {
            true => " Tout ce dossier est effacé, avec les sauvegardes que le jeu y garde.",
            false => "",
        };
        let text = format!(
            "Supprimer {} de ce PC ?\n\n{}\n\nLe jeu reste sur ton compte {}.{saves}",
            game.name(),
            dir.display(),
            game.source
        );
        let answer = rfd::MessageDialog::new()
            .set_title("Désinstaller")
            .set_description(text)
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if answer == rfd::MessageDialogResult::Yes {
            self.start_job(ctx, id, epic::Task::Uninstall(dir));
        }
    }

    fn choose_cover(&mut self, id: &str) {
        let Some(picked) = rfd::FileDialog::new()
            .add_filter("Images", &["jpg", "jpeg", "png", "webp"])
            .pick_file()
        else {
            return;
        };
        let dir = self.data_dir.join("covers");
        let extension = picked.extension().unwrap_or_default().to_string_lossy();
        // Nom toujours nouveau : le cache d'images est indexé par chemin.
        let copy = dir.join(format!("{}.{extension}", library::now()));
        if let Err(e) = fs::create_dir_all(&dir).and_then(|()| fs::copy(&picked, &copy)) {
            return self.messages.push(format!("Copie de la jaquette : {e}"));
        }
        if let Some(game) = self.game_mut(id) {
            let old = game.custom_cover.replace(copy);
            self.save();
            if let Some(old) = old {
                let _ = fs::remove_file(old);
            }
        }
    }

    fn add_game(&mut self) {
        let Some(path) = pick_program(&["exe", "bat"]) else {
            return;
        };
        self.editing = Some(Found {
            id: format!("manuel:{}", library::now()),
            name: file_name(&path),
            install_dir: parent(&path),
            launch: Launch::Exe {
                dir: parent(&path),
                args: String::new(),
                path: path.clone(),
            },
            cover: None,
            hero: None,
            icon: Some(path),
            playtime: None,
            store_played: None,
        });
    }

    fn remove_game(&mut self, id: &str) {
        let games = &mut self.library.games;
        let Some(i) = games.iter().position(|g| g.found.id == id) else {
            return;
        };
        let cover = games.remove(i).custom_cover;
        self.save();
        if let Some(cover) = cover {
            let _ = fs::remove_file(cover);
        }
    }

    fn edit_window(&mut self, ctx: &egui::Context) {
        let Some(mut found) = self.editing.take() else {
            return;
        };
        let (mut save, mut cancel) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("jeu")).show(ctx, |ui| {
            ui.label(RichText::new("Jeu ajouté à la main").font(self.bold(1.4)));
            ui.add_space(8.0);
            game_form(ui, &mut found);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                // Une analyse en cours a déjà lu la bibliothèque : elle effacerait ce changement.
                let ready =
                    !found.name.trim().is_empty() && self.scan.is_none() && self.moving.is_none();
                let label = if self.scan.is_some() {
                    "Analyse…"
                } else {
                    "Enregistrer"
                };
                save = ui.add_enabled(ready, self.accent_button(label)).clicked();
                cancel = ui.button("Annuler").clicked();
            });
        });
        if save {
            found.name = found.name.trim().into();
            self.library.set_manual(found);
            self.save();
            self.start_scan(ctx);
        } else if !cancel && !modal.should_close() {
            self.editing = Some(found);
        }
    }

    fn plan_tidy(&mut self) {
        let library = &self.library;
        let root = library.games_root();
        let name = |rom: &Path| {
            let id = format!("rom:{}", rom.to_string_lossy().to_lowercase());
            let game = library.games.iter().find(|g| g.found.id == id);
            game.map_or_else(
                || emulation::title(&rom.file_stem().unwrap_or_default().to_string_lossy()),
                |g| g.name().into(),
            )
        };
        let plans = library.emulators.iter();
        let plans = plans.map(|e| {
            (
                e.name.clone(),
                tidy::plan(e, &library.emulators, &root, name),
            )
        });
        self.tidying = Some(plans.collect());
    }

    fn tidy_window(&mut self, ctx: &egui::Context) {
        let Some(plans) = self.tidying.take() else {
            return;
        };
        let root = self.library.games_root();
        let (mut start, mut cancel) = (false, false);
        let ready = plans
            .iter()
            .flat_map(|(_, p)| p)
            .any(|p| !p.moves.is_empty());
        let modal = egui::Modal::new(egui::Id::unique("ranger")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.label(RichText::new("Réorganiser mes dossiers de jeux").font(self.bold(1.4)));
            ui.label("Un dossier par console, puis un dossier par jeu.");
            ui.label(format!("Dans {}", root.display()));
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    for (name, plan) in &plans {
                        ui.label(RichText::new(name).font(self.bold(1.0)));
                        match plan {
                            Err(e) => {
                                ui.label(format!("Pas rangé : {e}"));
                            }
                            Ok(plan) if plan.moves.is_empty() => {
                                ui.colored_label(self.theme.weak(), "Rien à déplacer.");
                            }
                            Ok(plan) => {
                                for (from, to) in &plan.moves {
                                    let to = to.strip_prefix(&root).unwrap_or(to);
                                    let to = to.display().to_string();
                                    ui.add(egui::Label::new(to).truncate())
                                        .on_hover_text(format!("Vient de {}", from.display()));
                                }
                                for note in &plan.notes {
                                    ui.colored_label(self.theme.weak(), note);
                                }
                            }
                        }
                        for left in plan.iter().flat_map(|p| &p.left) {
                            ui.label(left);
                        }
                        ui.add_space(8.0);
                    }
                });
            ui.label("Les fichiers sont déplacés, pas copiés. Rien n'est supprimé ni remplacé.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                start = ui
                    .add_enabled(ready, self.accent_button("Réorganiser"))
                    .clicked();
                cancel = ui.button("Annuler").clicked();
            });
        });
        if start {
            let (sender, receiver) = channel();
            let ctx = ctx.clone();
            thread::spawn(move || {
                let plans = plans.into_iter().filter_map(|(_, plan)| plan.ok());
                let plans = plans.filter(|p| !p.moves.is_empty());
                let done = plans.map(|p| {
                    let result = tidy::run(&p);
                    (p, result)
                });
                let _ = sender.send(done.collect());
                ctx.request_repaint();
            });
            self.moving = Some(receiver);
        } else if !cancel && !modal.should_close() {
            self.tidying = Some(plans);
        }
    }

    fn finish_moving(&mut self, ctx: &egui::Context) {
        let Some(receiver) = &self.moving else {
            return;
        };
        match receiver.try_recv() {
            Ok(done) => {
                for (plan, result) in done {
                    let name = &plan.emulator.name;
                    match result {
                        Ok(()) => self.library.follow_move(name, &plan.target, &plan.moves),
                        Err(e) => self.messages.push(format!("{name} pas rangé : {e}")),
                    }
                }
                self.draft = self.library.emulators.clone();
                self.save();
                self.start_scan(ctx);
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.messages.push("Le rangement a échoué.".into());
            }
        }
        self.moving = None;
    }

    /// Dossier unique des jeux : le voir, le changer, l'ouvrir, le réorganiser.
    fn games_root_card(&mut self, ui: &mut Ui, draft: &[Emulator]) {
        let root = self.library.games_root();
        self.emulator_card().show(ui, |ui| {
            ui.set_width(ui.available_width().min(EMULATOR_WIDTH));
            ui.label(RichText::new("Dossier de tous mes jeux").font(self.bold(1.1)));
            ui.colored_label(
                self.theme.weak(),
                "Mets tout dedans, puis choisis « Réorganiser » dans « ⋯ » : \
                 chaque jeu va dans le dossier de sa console.",
            );
            ui.horizontal(|ui| {
                if path_button(ui, &root).clicked()
                    && let Some(picked) = rfd::FileDialog::new().pick_folder()
                {
                    self.library.games_root = picked;
                    self.save();
                }
                let saved = !draft.is_empty() && draft == self.library.emulators;
                let ready = saved && self.scan.is_none() && self.moving.is_none();
                more(ui, FIELD_HEIGHT, |ui| {
                    let button = egui::Button::new("Réorganiser mes dossiers de jeux");
                    if ui
                        .add_enabled(ready, button)
                        .on_hover_text("Montre d'abord ce qui va bouger. Rien n'est supprimé.")
                        .on_disabled_hover_text("Ajoute un émulateur et enregistre d'abord.")
                        .clicked()
                    {
                        self.plan_tidy();
                    }
                    if ui.button("Ouvrir le dossier").clicked() {
                        let result = create_dir(&root).and_then(|()| library::open_folder(&root));
                        self.report(result);
                    }
                });
            });
            if self.moving.is_some() {
                ui.label("Réorganisation en cours, laisse Gamarium ouvert…");
            }
        });
    }

    /// Enregistre les émulateurs. Ceux sans dossier choisi reçoivent celui de leur console.
    fn save_emulators(&mut self, draft: &mut Vec<Emulator>, ctx: &egui::Context) {
        let root = self.library.games_root();
        let mut emulators = draft.clone();
        for emulator in &mut emulators {
            if emulator.roms_dir.as_os_str().is_empty() {
                emulator.roms_dir = tidy::console_dir(&root, &emulator.name);
                if let Err(e) = create_dir(&emulator.roms_dir) {
                    return self.messages.push(e);
                }
            }
        }
        self.library.emulators = emulators.clone();
        *draft = emulators;
        self.save();
        self.start_scan(ctx);
    }

    fn drop_window(&mut self, ctx: &egui::Context) {
        let Some(text) = &self.dropping else { return };
        let (mut confirm, mut cancel) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("retirer")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new("Retirer de Gamarium ?").font(self.bold(1.4)));
            ui.label(text);
            ui.label(
                "Leurs favoris, noms choisis, jaquettes choisies et temps de jeu seront perdus. \
                 Les fichiers des jeux ne sont pas touchés.",
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                confirm = ui.add(self.accent_button("Retirer")).clicked();
                cancel = ui.button("Annuler").clicked();
            });
        });
        if confirm {
            let mut draft = std::mem::take(&mut self.draft);
            self.save_emulators(&mut draft, ctx);
            self.draft = draft;
        }
        if confirm || cancel || modal.should_close() {
            self.dropping = None;
        }
    }

    /// Icône du programme, sinon l'icône officielle intégrée.
    fn emulator_icon(
        &mut self,
        ctx: &egui::Context,
        exe: &Path,
        name: &str,
    ) -> Option<TextureHandle> {
        let icon = self.covers.get(ctx, exe, ICON_PIXELS);
        icon.or_else(|| self.icons.get(name).cloned())
    }

    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, mut name)) = self.renaming.take() else {
            return;
        };
        let (mut save, mut cancel) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("renommer")).show(ctx, |ui| {
            ui.label(RichText::new("Renommer").font(self.bold(1.4)));
            ui.label("Le fichier du jeu et ses sauvegardes ne changent pas.");
            ui.add_space(8.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut name)
                    .hint_text("Vide : nom d'origine")
                    .desired_width(FIELD_WIDTH),
            );
            if field.lost_focus() {
                save = ui.input(|i| i.key_pressed(egui::Key::Enter));
            } else if ui.memory(|m| m.focused().is_none()) {
                field.request_focus();
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                save |= ui.add(self.accent_button("Enregistrer")).clicked();
                cancel = ui.button("Annuler").clicked();
            });
        });
        if save {
            if let Some(game) = self.game_mut(&id) {
                game.rename(&name);
                self.save();
            }
        } else if !cancel && !modal.should_close() {
            self.renaming = Some((id, name));
        }
    }

    /// Listes d'un jeu. Une liste sans jeu disparaît.
    fn lists_window(&mut self, ctx: &egui::Context) {
        let Some((id, mut new)) = self.listing.take() else {
            return;
        };
        let Some(game) = self.library.games.iter().find(|g| g.found.id == id) else {
            return;
        };
        let title = format!("Listes de {}", game.name());
        let mut lists = self.library.lists();
        // Celles d'un jeu masqué ne sont pas dans le menu.
        for list in &game.lists {
            if !lists
                .iter()
                .any(|(l, _)| banners::plain(l) == banners::plain(list))
            {
                lists.push((list.clone(), 0));
            }
        }
        let mut choices: Vec<_> = lists
            .into_iter()
            .map(|(list, _)| (game.in_list(&list), list))
            .collect();
        let (mut changed, mut done) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("listes")).show(ctx, |ui| {
            ui.set_width(FIELD_WIDTH);
            let title = RichText::new(title).font(self.bold(1.4));
            ui.add(egui::Label::new(title).truncate());
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| {
                    for (on, list) in &mut choices {
                        changed |= ui.checkbox(on, list.as_str()).changed();
                    }
                });
            ui.add_space(4.0);
            let mut add = false;
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut new)
                        .hint_text("Nouvelle liste : À finir, Entre potes…")
                        .char_limit(40)
                        .desired_width(FIELD_WIDTH - 100.0),
                );
                add = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                add |= ui.button("Ajouter").clicked();
            });
            if add && !new.trim().is_empty() {
                choices.push((true, new.trim().into()));
                new.clear();
                changed = true;
            }
            ui.add_space(8.0);
            done = ui.add(self.accent_button("Terminé")).clicked();
        });
        if changed && let Some(game) = self.game_mut(&id) {
            for (on, list) in &choices {
                game.set_list(list, *on);
            }
            self.save();
        }
        if !done && !modal.should_close() {
            self.listing = Some((id, new));
        }
    }

    fn delete_list(&mut self, list: &str) {
        let answer = rfd::MessageDialog::new()
            .set_title("Supprimer la liste")
            .set_description(format!(
                "Supprimer la liste « {list} » ?\n\nLes jeux restent dans Gamarium."
            ))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if answer == rfd::MessageDialogResult::Yes {
            for game in &mut self.library.games {
                game.set_list(list, false);
            }
            self.save();
            self.show = Show::All;
        }
    }

    /// Réglages graphiques d'un émulateur. Chaque choix est écrit tout de suite dans son fichier.
    fn tuning_window(&mut self, ctx: &egui::Context) {
        let Some(emulator) = self.tuning.clone() else {
            return;
        };
        let settings = tuning::settings(&emulator);
        // Relu à chaque image : l'émulateur, ouvert d'ici, peut l'avoir changé.
        let config = tuning::config(&emulator);
        let current = config.as_ref().map(|file| tuning::read(&emulator, file));
        let mut chosen = None;
        let mut custom = self.tuning_custom;
        let mut keys = self.tuning_keys && !settings.is_empty();
        let mut capture = self.capture.take().filter(|_| keys);
        let mut mapped = None;
        let mut pad_tab = self.pad_tab;
        let mut view = self.pad_view.take();
        let (mut open, mut close) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("réglages")).frame(roomy(ctx)).show(ctx, |ui| {
            let height = ctx.content_rect().height() - 70.0;
            let area = egui::ScrollArea::vertical()
                .min_scrolled_height(height)
                .max_height(height);
            area.show(ui, |ui| {
                // Assez large pour la manette, montrée à l'image d'avant.
                let width = if view.is_some() { pad_width(ui, 445.0) } else { 520.0 };
                ui.set_width(width);
                let title = format!("Réglages : {}", emulator.name);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).font(self.bold(1.4)));
                    if !settings.is_empty() {
                        ui.add_space(16.0);
                        ui.selectable_value(&mut keys, false, "Image");
                        ui.selectable_value(&mut keys, true, "Touches");
                    }
                });
                ui.add_space(8.0);
                match (&config, &current) {
                    _ if settings.is_empty() => {
                        ui.label("Gamarium ne sait pas changer les réglages de cet émulateur : ouvre-le.");
                    }
                    _ if keys => match mapping::load(&emulator, config.as_deref()) {
                        Ok(Some(mapping)) => {
                            let pad = if mapping.both() { pad_tab } else { mapping.uses_pad() };
                            mapped = self.mapping_tabs(ui, &emulator, &mapping, pad, &mut pad_tab);
                            if pad {
                                let view = view.get_or_insert_default();
                                mapped = mapped.take().or(self.emulator_pad(ui, &emulator, &mapping, view));
                            } else {
                                view = None;
                                let keyboard = self.keyboard_panel(ui, &emulator, &mapping, &mut capture);
                                mapped = mapped.take().or(keyboard);
                            }
                        }
                        Ok(None) => {
                            ui.label("Ouvre cet émulateur une première fois, puis ferme-le : il crée ses réglages.");
                        }
                        Err(e) => {
                            ui.label(e);
                        }
                    },
                    (Some(file), Some(Ok(values))) => {
                        ui.label("Fais le choix émulateur fermé. Il vaut pour tous ses jeux.");
                        ui.add_space(8.0);
                        let active = tuning::active(&emulator, values).filter(|_| !custom);
                        ui.horizontal(|ui| {
                            let mut button = |name, hint, selected| {
                                let button = egui::Button::new(name)
                                    .selected(selected)
                                    .min_size(vec2(120.0, 38.0));
                                ui.add(button).on_hover_text(hint).clicked()
                            };
                            for (i, (name, hint)) in tuning::profiles(&emulator).into_iter().enumerate()
                            {
                                if button(name, hint, active == Some(i)) {
                                    chosen = Some(tuning::profile(&emulator, i));
                                    custom = false;
                                }
                            }
                            let hint = "Tes propres choix, dans les listes en dessous. Gamarium les garde si tu essaies un autre profil.";
                            if button("Personnalisé", hint, active.is_none()) && active.is_some() {
                                chosen = tuning::custom(&emulator, file);
                                custom = true;
                            }
                        });
                        ui.add_space(8.0);
                        egui::Grid::new("choix")
                            .num_columns(2)
                            .spacing(vec2(24.0, 10.0))
                            .show(ui, |ui| {
                                for (i, setting) in settings.iter().enumerate() {
                                    let value = values[i].as_deref().unwrap_or("");
                                    let is = |v: &str| tuning::same(v, value);
                                    let name = setting.choices.iter().find(|(_, v)| is(v));
                                    let name = match name {
                                        Some((name, _)) => name,
                                        None if value.is_empty() => "Réglage d'origine",
                                        None => value,
                                    };
                                    let label = ui.label(setting.label);
                                    egui::ComboBox::from_id_salt(setting.label)
                                        .selected_text(name)
                                        .width(240.0)
                                        .show_ui(ui, |ui| {
                                            for (name, v) in setting.choices {
                                                if ui.selectable_label(is(v), *name).clicked() {
                                                    let mut values = vec![None; settings.len()];
                                                    values[i] = Some(v.to_string());
                                                    chosen = Some(values);
                                                }
                                            }
                                        })
                                        .response
                                        .labelled_by(label.id);
                                    ui.end_row();
                                }
                            });
                        if let Some(before) = tuning::before(&emulator, file)
                            && before != *values
                        {
                            ui.add_space(8.0);
                            let button = ui.button("Remettre mes réglages d'avant");
                            let hint = "Ceux d'avant le premier changement fait par Gamarium.";
                            if button.on_hover_text(hint).clicked() {
                                chosen = Some(before);
                            }
                        }
                    }
                    (_, Some(Err(e))) => {
                        ui.label(e);
                    }
                    _ => {
                        ui.label("Ouvre cet émulateur une première fois, puis ferme-le : il crée ses réglages.");
                    }
                }
                // Le bandeau des messages est caché par cette fenêtre.
                for message in &self.messages {
                    ui.colored_label(self.theme.accent, message);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let hint = "Ouvre l'émulateur sans jeu, pour tous ses autres réglages.";
                    let label = match &current {
                        Some(Ok(_)) if !settings.is_empty() => "Plus de réglages dans",
                        _ => "Ouvrir",
                    };
                    let label = format!("{label} {}", emulator.name);
                    open = ui.button(label).on_hover_text(hint).clicked();
                    close = ui.add(self.accent_button("Fermer")).clicked();
                });
            });
        });
        if let (Some(values), Some(file)) = (chosen, &config) {
            self.messages.clear();
            let result = tuning::apply(&emulator, file, &values);
            if result.is_err() {
                custom = self.tuning_custom;
            }
            self.report(result);
        }
        self.tuning_custom = custom;
        if let Some(result) = mapped {
            self.messages.clear();
            self.report(result);
        }
        self.tuning_keys = keys;
        self.capture = capture;
        self.pad_tab = pad_tab;
        self.pad_view = view.filter(|_| keys);
        if open {
            self.report(library::launch(&Launch::Exe {
                dir: parent(&emulator.exe),
                path: emulator.exe,
                args: String::new(),
            }));
        }
        if close || modal.should_close() {
            self.tuning = None;
            self.tuning_custom = false;
            self.capture = None;
            self.pad_view = None;
        }
    }

    /// Choix entre manette et clavier, et touches par défaut.
    fn mapping_tabs(
        &self,
        ui: &mut Ui,
        emulator: &Emulator,
        mapping: &mapping::Mapping,
        current: bool,
        tab: &mut bool,
    ) -> Option<Result<(), String>> {
        let mut result = None;
        ui.horizontal(|ui| {
            for (name, pad) in [("Manette", true), ("Clavier", false)] {
                let button = egui::Button::new(name)
                    .selected(current == pad)
                    .min_size(vec2(120.0, 34.0));
                let mut button = ui.add(button);
                if !mapping.both() {
                    let hint = format!("{} accepte l'un ou l'autre, pas les deux.", emulator.name);
                    button = button.on_hover_text(hint);
                }
                if button.clicked() && mapping.both() {
                    *tab = pad;
                } else if button.clicked() && current != pad {
                    result = Some(mapping.switch(emulator, pad));
                }
            }
            more(ui, 34.0, |ui| {
                if ui.button("Touches par défaut").clicked() {
                    result = Some(mapping.set_defaults(emulator, current));
                }
                let button = egui::Button::new("Remettre mes touches d'avant");
                let hint = "Celles d'avant le premier changement fait par Gamarium.";
                let button = ui.add_enabled(mapping.has_before(), button);
                if button.on_hover_text(hint).clicked() {
                    result = Some(mapping.restore(emulator));
                }
            });
        });
        ui.add_space(8.0);
        result
    }

    /// Manette d'un émulateur : chaque bouton reçoit un bouton de la console.
    fn emulator_pad(
        &self,
        ui: &mut Ui,
        emulator: &Emulator,
        mapping: &mapping::Mapping,
        view: &mut padview::State,
    ) -> Option<Result<(), String>> {
        let accepts = |input| mapping.accepts(input);
        let label = |input| {
            let labels = mapping.on_pad(input).into_iter();
            let labels: Vec<_> = labels.map(|i| mapping.controls[i].label).collect();
            labels.join(" + ")
        };
        self.draw_pad(ui, view, accepts, label, |ways| mapping.whole(ways));
        let mut result = None;
        self.choices(
            ui,
            view,
            accepts,
            &["Émulateur fermé, sinon il efface le changement."],
            |ui, input| {
                let now = mapping.on_pad(input);
                ui.label("Sur la console, ce bouton fait :");
                ui.horizontal_wrapped(|ui| {
                    for (i, control) in mapping.controls.iter().enumerate() {
                        let offered = mapping.offered(i, input) || now.contains(&i);
                        if offered && chip(ui, control.label, now.contains(&i)) {
                            result = Some(mapping.assign(emulator, input, Some(i)));
                        }
                    }
                    if chip(ui, "Rien", now.is_empty()) {
                        result = Some(mapping.assign(emulator, input, None));
                    }
                });
                result.is_some()
            },
        );
        result
    }

    /// Dessin de la manette. Un clic ou un appui choisit le bouton à régler.
    fn draw_pad(
        &self,
        ui: &mut Ui,
        view: &mut padview::State,
        accepts: impl Fn(usize) -> bool + Copy,
        label: impl Fn(usize) -> String + Copy,
        whole: impl Fn(&[usize]) -> Option<&'static str> + Copy,
    ) {
        view.follow_pad(ui.ctx(), accepts);
        let values =
            std::array::from_fn(|i| padview::summary(&padview::SPOTS[i], accepts, label, whole));
        if let Some(i) = padview::show(ui, &self.theme, view, &values) {
            let mut inputs = padview::SPOTS[i].inputs.iter().copied();
            view.selected = inputs.find(|input| accepts(*input));
        }
    }

    /// Choix pour le bouton sélectionné. `fill` rend vrai une fois le choix fait.
    fn choices(
        &self,
        ui: &mut Ui,
        view: &mut padview::State,
        accepts: impl Fn(usize) -> bool,
        notes: &[&str],
        fill: impl FnOnce(&mut Ui, usize) -> bool,
    ) {
        ui.add_space(16.0);
        let frame = Frame::new()
            .fill(self.theme.card.gamma_multiply(0.45))
            .stroke(Stroke::new(1.0, self.theme.border()))
            .corner_radius(self.theme.rounding)
            .inner_margin(12.0);
        frame.show(ui, |ui| {
            // Hauteur fixe : la manette ne bouge pas quand les choix apparaissent.
            ui.set_min_size(vec2(ui.available_width(), 146.0));
            let Some(input) = view.selected else {
                let text = match view.connected() {
                    true => "Appuie sur un bouton de ta manette, ou clique dessus",
                    false => "Clique sur un bouton, ou allume ta manette et appuie dessus",
                };
                ui.vertical_centered(|ui| {
                    ui.add_space(34.0);
                    ui.label(RichText::new(text).font(self.bold(1.2)));
                    ui.add_space(6.0);
                    for note in notes {
                        ui.label(RichText::new(*note).small().color(self.theme.weak()));
                    }
                });
                return;
            };
            ui.horizontal(|ui| {
                let title = RichText::new(padview::title(input)).font(self.bold(1.2));
                ui.label(title.color(self.theme.accent));
                let ways = padview::spot_of(input).inputs;
                for &other in ways.iter().filter(|i| ways.len() > 1 && accepts(**i)) {
                    if chip(ui, padview::way(other), other == input) {
                        view.selected = Some(other);
                    }
                }
            });
            if fill(ui, input) {
                view.selected = None;
            }
        });
    }

    /// Manette d'un jeu PC : chaque bouton enfonce une touche du clavier ou de la souris.
    fn pad_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.pad_game.clone() else {
            return;
        };
        let Some(game) = self.game_mut(&id) else {
            self.pad_game = None;
            return;
        };
        let (name, before) = (game.name().to_string(), game.pad_keys.clone());
        let mut keys = before.clone();
        let mut view = self.pad_view.take().unwrap_or_default();
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("manette")).frame(roomy(ctx)).show(ctx, |ui| {
            let height = ctx.content_rect().height() - 70.0;
            let area = egui::ScrollArea::vertical()
                .min_scrolled_height(height)
                .max_height(height);
            area.show(ui, |ui| {
                ui.set_width(pad_width(ui, 390.0));
                let title = format!("Manette : {name}");
                ui.label(RichText::new(title).font(self.bold(1.4)));
                ui.add_space(8.0);
                let label = |input| {
                    let key = before.keys.get(&input);
                    key.map_or(String::new(), |k| mapping::name(mapping::Input::Key(*k)))
                };
                let whole = |ways: &[usize]| {
                    let mouse = padkeys::stick(ways[0]).is_some_and(|s| before.mouse[s]);
                    mouse.then_some("Souris")
                };
                self.draw_pad(ui, &mut view, |_| true, label, whole);
                let typed = view.typed();
                let notes = [
                    "Marche quand Gamarium est ouvert et le jeu devant. Si le jeu lit déjà la manette, il reçoit les deux : enlève ce bouton dans ses options.",
                    "Jeu en ligne avec anti-triche : des touches envoyées par un programme peuvent être mal vues, à tes risques.",
                ];
                    self.choices(ui, &mut view, |_| true, &notes, |ui, input| {
                    const ESCAPE: u16 = 0x1B;
                    let mut key = match typed {
                        mapping::Captured::Done(mapping::Input::Key(key)) => Some(key),
                        mapping::Captured::Cancelled => return true,
                        _ => None,
                    };
                    ui.label("Appuie sur la touche du clavier voulue, ou choisis :");
                    let mut done = false;
                    ui.horizontal_wrapped(|ui| {
                        let now = before.keys.get(&input).copied();
                        for vk in [0x01, 0x02, 0x04, 0x20, 0x0D, ESCAPE, 0x09, 0xA0, 0xA2] {
                            let name = mapping::name(mapping::Input::Key(vk));
                            if chip(ui, &name, now == Some(vk)) {
                                key = Some(vk);
                            }
                        }
                        if chip(ui, "Rien", false) {
                            keys.clear(input);
                            done = true;
                        }
                    });
                    let ways = padview::spot_of(input).inputs;
                    if ways.len() > 1 {
                        ui.horizontal(|ui| {
                            ui.label("Les quatre sens d'un coup :");
                            let letters = mapping::stick_keys();
                            let arrows = [0x26, 0x28, 0x25, 0x27];
                            let [up, down, left, right] =
                                letters.map(|k| mapping::name(mapping::Input::Key(k)));
                            let letters_name = format!("{up}{left}{down}{right}");
                            for (name, four) in [(letters_name.as_str(), letters), ("Flèches", arrows)]
                            {
                                if chip(ui, name, false) {
                                    for (way, key) in ways.iter().zip(four) {
                                        keys.set(*way, key);
                                    }
                                    done = true;
                                }
                            }
                            if let Some(stick) = padkeys::stick(ways[0])
                                && chip(ui, "Souris", before.mouse[stick])
                            {
                                ways[..4].iter().for_each(|way| keys.clear(*way));
                                keys.mouse[stick] = true;
                                done = true;
                            }
                        });
                    }
                    if let Some(key) = key {
                        keys.set(input, key);
                        done = true;
                    }
                    done
                });
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    close = ui.add(self.accent_button("Fermer")).clicked();
                    let button = egui::Button::new("Tout effacer").min_size(vec2(0.0, 38.0));
                    if !before.is_empty() && ui.add(button).clicked() {
                        keys = Default::default();
                    }
                });
            });
        });
        if keys != before
            && let Some(game) = self.game_mut(&id)
        {
            game.pad_keys = keys;
            self.save();
            self.follow_pad_keys();
        }
        self.pad_view = Some(view);
        if close || modal.should_close() {
            self.pad_view = None;
            self.pad_game = None;
        }
    }

    /// Touches du clavier d'un émulateur. Rend le résultat du changement demandé, s'il y en a un.
    fn keyboard_panel(
        &self,
        ui: &mut Ui,
        emulator: &Emulator,
        mapping: &mapping::Mapping,
        capture: &mut Option<mapping::Capture>,
    ) -> Option<Result<(), String>> {
        use mapping::{Capture, Captured, Slot};
        let mut result = None;
        if let Some(waiting) = capture {
            match waiting.poll() {
                Captured::Waiting => ui.ctx().request_repaint(),
                Captured::Cancelled => *capture = None,
                Captured::Done(input) => {
                    result = Some(mapping.set(emulator, waiting.control, Some(input)));
                    *capture = None;
                }
            }
        }
        ui.label("Émulateur fermé, clique sur une case puis appuie sur la touche voulue. Échap annule, un clic droit vide la case.");
        if mapping.mouse() {
            ui.label("Les boutons de la souris marchent aussi.");
        }
        ui.add_space(8.0);
        let table = egui::Grid::new("touches")
            .num_columns(2)
            .spacing(vec2(24.0, 6.0));
        let fill = |ui: &mut Ui| {
            for (i, control) in mapping.controls.iter().enumerate() {
                let label = ui.label(control.label);
                let waiting = capture.as_ref().is_some_and(|c| c.control == i);
                let slot = &mapping.slots[i][0];
                let text = match slot {
                    _ if waiting => "Appuie…".to_string(),
                    Slot::Empty => "—".into(),
                    Slot::Is(input) => mapping::name(*input),
                    Slot::Other(_) => "Autre".into(),
                };
                let button = egui::Button::new(text)
                    .selected(waiting)
                    .min_size(vec2(170.0, 28.0));
                let mut cell = ui.add(button).labelled_by(label.id);
                if let Slot::Other(raw) = slot {
                    cell = cell.on_hover_text(format!("Réglé dans l'émulateur : {raw}"));
                }
                if cell.clicked() {
                    *capture = Some(Capture::new(i));
                } else if cell.secondary_clicked() {
                    result = Some(mapping.set(emulator, i, None));
                }
                ui.end_row();
            }
        };
        egui::ScrollArea::vertical()
            .max_height(360.0)
            .auto_shrink([false, true])
            .show(ui, |ui| table.show(ui, fill));
        result
    }

    /// Indices des jeux à afficher, filtrés et triés.
    fn visible_games(&self) -> Vec<usize> {
        let search = banners::key(&self.search);
        let library = &self.library;
        let games = &library.games;
        let mut visible: Vec<usize> = (0..games.len())
            .filter(|&i| {
                let g = &games[i];
                (match &self.show {
                    Show::All => library.shown(g),
                    Show::Hidden => g.hidden && library.enabled(&g.source),
                    Show::List(list) => library.shown(g) && g.in_list(list),
                }) && self.source.as_ref().is_none_or(|s| *s == g.source)
                    && banners::key(g.name()).contains(&search)
            })
            .collect();
        visible.sort_by_cached_key(|&i| {
            let g = &games[i];
            let name = banners::plain(g.name());
            let (recent, source) = match library.sort {
                Sort::Name => (0, None),
                Sort::Recent => (u64::MAX - g.last_played.unwrap_or(0), None),
                Sort::Played => (u64::MAX - g.playtime().unwrap_or(0), None),
                Sort::Size => (u64::MAX - g.size.unwrap_or(0), None),
                Sort::Source => (0, Some(library.rank(&g.source))),
            };
            // Les jeux installés d'abord.
            (!g.installed, recent, source, name)
        });
        visible
    }

    /// Répartit les jeux selon `SECTIONS`, sans changer leur ordre.
    fn split(&self, games: &[usize]) -> [Vec<usize>; 3] {
        let mut sections: [Vec<usize>; 3] = Default::default();
        for &i in games {
            sections[section_of(&self.library.games[i])].push(i);
        }
        sections
    }

    fn closed(&self) -> [bool; 3] {
        self.library.closed.unwrap_or([false, false, true])
    }

    /// Une recherche ouvre tout, pour ne cacher aucun résultat.
    fn is_open(&self, section: usize) -> bool {
        !self.closed()[section] || !self.search.trim().is_empty()
    }

    fn bold(&self, scale: f32) -> FontId {
        FontId::new(self.theme.font_size * scale, theme::bold_family())
    }

    fn section(&self, ui: &mut Ui, label: &str) {
        ui.add_space(14.0);
        ui.label(
            RichText::new(label)
                .font(self.bold(0.8))
                .color(self.theme.weak()),
        );
    }

    /// Fond au survol : dégradé qui s'efface vers la droite.
    fn hover_fade(&self, painter: &egui::Painter, rect: Rect) {
        let tint = self.theme.accent.gamma_multiply(0.14);
        let mut fade = egui::Mesh::default();
        fade.colored_vertex(rect.left_top(), tint);
        fade.colored_vertex(rect.left_bottom(), tint);
        fade.colored_vertex(rect.right_top(), Color32::TRANSPARENT);
        fade.colored_vertex(rect.right_bottom(), Color32::TRANSPARENT);
        fade.add_triangle(0, 1, 2);
        fade.add_triangle(1, 2, 3);
        painter.add(fade);
    }

    /// Ligne de la barre latérale : icône, texte, information à droite.
    fn row(&self, ui: &mut Ui, selected: bool, icon: RowIcon, label: &str, meta: &str) -> Response {
        let size = vec2(ui.available_width(), ROW_HEIGHT);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| egui::WidgetInfo::selected(Role::Button, true, selected, label));
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        let theme = &self.theme;
        let painter = ui.painter();
        let active = selected || response.has_focus();
        let hovered = response.hovered();
        if active {
            painter.rect_filled(rect, theme.rounding, theme.accent.gamma_multiply(0.16));
        } else if hovered {
            self.hover_fade(painter, rect);
        }
        if active || hovered {
            let inset = if hovered { 0.0 } else { 8.0 };
            let bar = Rect::from_min_size(
                rect.min + vec2(0.0, inset),
                vec2(3.0, ROW_HEIGHT - 2.0 * inset),
            );
            painter.rect_filled(bar, 2, theme.accent);
        }

        let slot = Rect::from_center_size(rect.left_center() + vec2(24.0, 0.0), vec2(24.0, 24.0));
        match icon {
            RowIcon::None => {}
            RowIcon::Image(Some(texture)) => {
                egui::Image::new(&texture)
                    .uv(crop(texture.resolution_vec2(), slot.size()))
                    .corner_radius(4)
                    .paint_at(ui, slot);
            }
            RowIcon::Image(None) => {
                painter.rect_filled(slot, 4, theme.card);
            }
            RowIcon::Ring(share) => {
                let rest = theme.weak();
                downloads::paint_ring(painter, slot.center(), share, rest, theme.accent);
            }
            RowIcon::Glyph(glyph) => {
                let color = if selected { theme.accent } else { theme.weak() };
                let font = FontId::proportional(theme.font_size * 1.15);
                painter.text(slot.center(), Align2::CENTER_CENTER, glyph, font, color);
            }
        }
        let small = FontId::proportional(theme.font_size * 0.85);
        let right = rect.right_center() - vec2(12.0, 0.0);
        let meta = painter.text(right, Align2::RIGHT_CENTER, meta, small, theme.weak());
        let left = slot.right() + 11.0;
        let color = if hovered { theme.accent } else { theme.text };
        self.text_line(
            ui,
            pos2(left, rect.center().y),
            meta.left() - left - 8.0,
            RichText::new(label).color(color),
        );
        response
    }

    /// Bandeau « ⌄ FAVORIS (2) » : un clic replie ou déplie la section.
    fn section_header(&mut self, ui: &mut Ui, section: usize, count: usize) {
        let size = vec2(ui.available_width(), ROW_HEIGHT);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let open = self.is_open(section);
        let label = SECTIONS[section];
        response.widget_info(|| egui::WidgetInfo::selected(Role::Button, true, open, label));
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        let theme = &self.theme;
        let painter = ui.painter();
        let lit = response.hovered() || response.has_focus();
        let color = if lit { theme.accent } else { theme.text };
        if lit {
            self.hover_fade(painter, rect);
            let bar = Rect::from_min_size(rect.min, vec2(3.0, ROW_HEIGHT));
            painter.rect_filled(bar, 2, theme.accent);
        }
        let turn = ui.ctx().animate_bool(response.id, open);
        let center = rect.left_center() + vec2(14.0, 0.0);
        chevron(painter, center, turn, color);
        let at = center + vec2(14.0, 0.0);
        let font = self.bold(0.95);
        let title = painter.text(at, Align2::LEFT_CENTER, label, font.clone(), color);
        let at = title.right_center() + vec2(6.0, 0.0);
        let count = format!("({count})");
        painter.text(at, Align2::LEFT_CENTER, count, font, theme.weak());
        if response.clicked() {
            let mut closed = self.closed();
            closed[section] = open;
            self.library.closed = Some(closed);
            self.save();
        }
    }

    /// Texte sur une ligne, centré verticalement, coupé par « … » s'il dépasse.
    fn text_line(&self, ui: &Ui, left_center: egui::Pos2, width: f32, text: impl Into<WidgetText>) {
        let font = FontId::proportional(self.theme.font_size);
        let galley = text
            .into()
            .into_galley(ui, Some(TextWrapMode::Truncate), width, font);
        let pos = left_center - vec2(0.0, galley.size().y / 2.0);
        ui.painter().galley(pos, galley, self.theme.text);
    }

    fn accent_button(&self, label: &str) -> egui::Button<'static> {
        let text = RichText::new(label)
            .font(self.bold(1.0))
            .color(self.theme.on_accent());
        egui::Button::new(text)
            .fill(self.theme.accent)
            .min_size(vec2(0.0, 38.0))
    }

    fn small_icon(&mut self, ui: &Ui, path: Option<PathBuf>) -> RowIcon {
        RowIcon::Image(path.and_then(|p| self.covers.get(ui.ctx(), &p, SMALL_ICON_PIXELS)))
    }

    /// Vrai logo de la plateforme, tiré de son programme.
    fn source_icon(&self, source: &str) -> Option<PathBuf> {
        let emulator = || self.library.emulators.iter().find(|e| e.name == source);
        self.launchers
            .get(source)
            .cloned()
            .or_else(|| Some(emulator()?.exe.clone()))
            .or_else(|| {
                // Le dernier ajouté est en fin de liste.
                let mut games = self.library.games.iter().rev();
                let game = games.find(|g| g.source == source && source == MANUAL)?;
                game.found.icon.clone().or_else(covers::gamepad)
            })
    }

    /// Plateformes qui ont des jeux, avec le nombre de jeux installés.
    fn sources(&self) -> Vec<(String, usize)> {
        let mut sources: Vec<(String, usize)> = Vec::new();
        for game in self.library.games.iter().filter(|g| self.library.shown(g)) {
            match sources.iter_mut().find(|(s, _)| *s == game.source) {
                Some((_, n)) => *n += usize::from(game.installed),
                None => sources.push((game.source.clone(), usize::from(game.installed))),
            }
        }
        sources.sort_by_cached_key(|(s, _)| self.library.rank(s));
        sources
    }

    /// Tuile de la barre latérale, illustrée par le bandeau d'un jeu.
    fn tile(
        &mut self,
        ui: &mut Ui,
        width: f32,
        selected: bool,
        image: Option<PathBuf>,
        label: &str,
        count: usize,
    ) -> Response {
        let (rect, response) = ui.allocate_exact_size(vec2(width, 84.0), Sense::click());
        response.widget_info(|| egui::WidgetInfo::selected(Role::Button, true, selected, label));
        let texture = image.and_then(|p| self.covers.get(ui.ctx(), &p, TILE_PIXELS));
        let theme = &self.theme;
        let lit = selected || response.hovered() || response.has_focus();
        let text = if let Some(texture) = texture {
            egui::Image::new(&texture)
                .uv(crop_hero(texture.resolution_vec2(), rect.size()))
                .tint(Color32::from_gray(if lit { 150 } else { 105 }))
                .corner_radius(theme.rounding)
                .paint_at(ui, rect);
            Color32::WHITE
        } else {
            let fill = theme.accent.gamma_multiply(if lit { 0.28 } else { 0.16 });
            ui.painter().rect_filled(rect, theme.rounding, fill);
            theme.text
        };
        let stroke = if lit {
            Stroke::new(2.0, theme.accent)
        } else {
            Stroke::new(1.0, theme.border())
        };
        let painter = ui.painter();
        painter.rect_stroke(rect, theme.rounding, stroke, StrokeKind::Inside);
        let left = rect.left() + 10.0;
        let number = pos2(left, rect.bottom() - 26.0);
        painter.text(number, Align2::LEFT_BOTTOM, count, self.bold(1.5), text);
        let name = pos2(left, rect.bottom() - 9.0);
        painter.text(name, Align2::LEFT_BOTTOM, label, self.bold(0.9), text);
        response
    }

    fn sidebar(&mut self, ui: &mut Ui, games: &[usize]) {
        let title = ui.label(RichText::new("Gamarium").font(self.bold(1.5)));
        if self.theme.noel {
            noel::hat(ui.ctx(), title.rect.min);
        }
        ui.add_space(6.0);
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Rechercher un jeu…  Ctrl+F")
                .margin(vec2(10.0, 8.0))
                .desired_width(f32::INFINITY),
        );
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F)) {
            search.request_focus();
        }
        ui.add_space(8.0);

        let shown: Vec<&Game> = self
            .library
            .games
            .iter()
            .filter(|g| self.library.shown(g))
            .collect();
        // Illustration : le jeu avec le plus d'heures, sinon le dernier lancé.
        let art = shown
            .iter()
            .rev() // à égalité, max_by_key garde le dernier : ici, le premier importé
            .filter(|g| g.found.hero.is_some())
            .max_by_key(|g| (g.playtime(), g.last_played))
            .and_then(|g| g.found.hero.clone());
        let count = shown.iter().filter(|g| g.installed).count();
        let hidden = self
            .library
            .games
            .iter()
            .filter(|g| g.hidden && self.library.enabled(&g.source))
            .count();
        let on_library = self.page == Page::Library;
        let active = on_library && self.source.is_none() && self.show == Show::All;
        let width = ui.available_width();
        let tile = self.tile(ui, width, active, art, "Tous les jeux", count);
        if tile.clicked() {
            self.show = Show::All;
            self.source = None;
            self.page = Page::Library;
        }

        ui.spacing_mut().item_spacing.y = 2.0;
        let sources = self.sources();
        let sections = self.split(games);
        let names: Vec<String> = sources.iter().map(|(s, _)| s.clone()).collect();
        let stores = names.partition_point(|s| !self.library.is_emulator(s));
        let mut lines = Vec::new();
        for (title, group) in [
            ("PLATEFORMES", 0..stores),
            ("ÉMULATEURS", stores..names.len()),
        ] {
            if !group.is_empty() {
                lines.push(Line::Title(title));
                lines.extend(group.map(Line::Source));
            }
        }
        let lists = self.library.lists();
        if !lists.is_empty() {
            lines.push(Line::Title("MES LISTES"));
            lines.extend((0..lists.len()).map(Line::List));
        }
        if hidden > 0 {
            lines.push(Line::Hidden);
        }
        for (section, games) in sections.iter().enumerate() {
            if games.is_empty() {
                continue;
            }
            lines.push(Line::Header(section));
            if self.is_open(section) {
                lines.extend(games.iter().copied().map(Line::Game));
            }
        }
        // Rien à suivre : la ligne disparaît.
        let downloads = self.page == Page::Downloads
            || !self.finished.is_empty()
            || self.transfers().next().is_some();
        let gifts = self.open_gifts();
        let rows = 3 + usize::from(downloads) + usize::from(gifts > 0);
        let footer = rows as f32 * (ROW_HEIGHT + 2.0) + 18.0;
        let height = (ui.available_height() - footer).max(ROW_HEIGHT);
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .max_height(height)
            .show_rows(ui, ROW_HEIGHT, lines.len(), |ui, rows| {
                for line in rows {
                    let i = match lines[line] {
                        Line::Game(i) => i,
                        Line::Header(section) => {
                            self.section_header(ui, section, sections[section].len());
                            continue;
                        }
                        Line::Title(title) => {
                            let size = vec2(ui.available_width(), ROW_HEIGHT);
                            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                            let at = rect.left_bottom() - vec2(0.0, 4.0);
                            let (font, color) = (self.bold(0.8), self.theme.weak());
                            ui.painter()
                                .text(at, Align2::LEFT_BOTTOM, title, font, color);
                            continue;
                        }
                        Line::Source(i) => {
                            let (source, n) = &sources[i];
                            let moving = egui::DragAndDrop::payload::<Dragged>(ui.ctx())
                                .is_some_and(|d| d.0 == *source);
                            let active =
                                moving || on_library && self.source.as_ref() == Some(source);
                            let icon = self.source_icon(source);
                            let icon = self.small_icon(ui, icon);
                            let row = self.row(ui, active, icon, source, &n.to_string());
                            let row = row.interact(Sense::click_and_drag());
                            row.dnd_set_drag_payload(Dragged(source.clone()));
                            // La plateforme prend tout de suite la place de celle survolée.
                            if let Some(dragged) = row.dnd_hover_payload::<Dragged>() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                                if self.library.move_source(&names, &dragged.0, source) {
                                    ui.ctx().request_repaint();
                                }
                            }
                            if row.drag_stopped() {
                                self.save();
                            }
                            if row.clicked() {
                                self.show = Show::All;
                                self.source = Some(source.clone());
                                self.page = Page::Library;
                            }
                            continue;
                        }
                        Line::List(i) => {
                            let (list, n) = &lists[i];
                            let active = on_library
                                && matches!(&self.show, Show::List(l) if banners::plain(l) == banners::plain(list));
                            // Icône du dernier jeu lancé de la liste.
                            let games = self.library.games.iter();
                            let games = games.filter(|g| self.library.shown(g) && g.in_list(list));
                            let last = games.max_by_key(|g| g.last_played);
                            let icon = last.and_then(|g| g.found.icon.clone());
                            let icon = self.small_icon(ui, icon);
                            let row = self.row(ui, active, icon, list, &n.to_string());
                            row.context_menu(|ui| {
                                if ui.button("Supprimer la liste").clicked() {
                                    self.delete_list(list);
                                }
                            });
                            if row.clicked() {
                                self.show = Show::List(list.clone());
                                self.source = None;
                                self.page = Page::Library;
                            }
                            continue;
                        }
                        Line::Hidden => {
                            let active = on_library && self.show == Show::Hidden;
                            let n = hidden.to_string();
                            if self.row(ui, active, RowIcon::None, "Masqués", &n).clicked() {
                                self.show = Show::Hidden;
                                self.source = None;
                                self.page = Page::Library;
                            }
                            continue;
                        }
                    };
                    let game = self.library.games[i].clone();
                    let icon = self.small_icon(ui, game.found.icon.clone());
                    let id = game.found.id.clone();
                    let active = matches!(&self.page, Page::Game(open) if *open == id);
                    // Ce qui décide de l'ordre est écrit à droite.
                    let meta = match self.library.sort {
                        Sort::Size => game.size.map(size_text),
                        Sort::Played => game.playtime().filter(|m| *m > 0).map(duration),
                        _ => None,
                    };
                    let meta = meta.unwrap_or_default();
                    // Le menu ouvert reste sur son jeu si la liste change.
                    let row = ui.push_id(&id, |ui| {
                        if !game.installed {
                            ui.multiply_opacity(0.55);
                        }
                        self.row(ui, active, icon, game.name(), &meta)
                    });
                    let row = row.inner;
                    row.context_menu(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.spacing_mut().button_padding.x = 10.0;
                        self.game_actions(ui, &id, &game, true);
                    });
                    if row.double_clicked() {
                        self.play(ui.ctx(), &id, None);
                    } else if row.clicked() {
                        self.page = Page::Game(id);
                    }
                }
            });
        ui.add_space(6.0);
        ui.separator();
        if downloads {
            self.downloads_row(ui);
        }
        if gifts > 0 {
            self.gifts_row(ui, gifts);
        }
        let active = self.page == Page::Journal;
        if self
            .row(ui, active, RowIcon::Glyph("▦"), "Carnet", "")
            .clicked()
            && !active
        {
            self.month = journal::today().month();
            self.page = Page::Journal;
        }
        let icon = RowIcon::Image(self.discord.clone());
        if self
            .row(ui, false, icon, "Rejoindre le Discord", "")
            .clicked()
        {
            ui.ctx().open_url(egui::OpenUrl::new_tab(DISCORD));
        }
        let active = self.page == Page::Settings;
        let row = self.row(ui, active, RowIcon::Glyph("⚙"), "Réglages", "");
        if row.clicked() && !active {
            self.open_emulator = None;
            self.page = Page::Settings;
            self.start_detection(ui.ctx());
        }
    }

    /// Case à cocher large : coche, icône, texte, information à droite.
    fn choice(
        &mut self,
        ui: &mut Ui,
        width: f32,
        checked: bool,
        icon: Option<PathBuf>,
        label: &str,
        meta: &str,
    ) -> bool {
        let (rect, response) = ui.allocate_exact_size(vec2(width, 44.0), Sense::click());
        response.widget_info(|| egui::WidgetInfo::selected(Role::CheckBox, true, checked, label));
        if !ui.is_rect_visible(rect) {
            return response.clicked();
        }
        let texture = icon.and_then(|p| self.covers.get(ui.ctx(), &p, SMALL_ICON_PIXELS));
        let theme = &self.theme;
        let painter = ui.painter();
        let lit = response.hovered() || response.has_focus();
        painter.rect_filled(rect, theme.rounding, theme.card);
        let border = if lit { theme.accent } else { theme.border() };
        painter.rect_stroke(
            rect,
            theme.rounding,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );

        let center = rect.left_center() + vec2(22.0, 0.0);
        let check = Rect::from_center_size(center, vec2(18.0, 18.0));
        if checked {
            painter.rect_filled(check, 4, theme.accent);
            let stroke = Stroke::new(2.0, theme.on_accent());
            let points = [vec2(-4.5, 0.0), vec2(-1.0, 3.5), vec2(4.5, -3.5)].map(|v| center + v);
            painter.line_segment([points[0], points[1]], stroke);
            painter.line_segment([points[1], points[2]], stroke);
        } else {
            painter.rect_stroke(check, 4, Stroke::new(1.0, theme.weak()), StrokeKind::Inside);
        }

        let mut left = check.right() + 12.0;
        if let Some(texture) = texture {
            let slot = pos2(left + 12.0, rect.center().y);
            let slot = Rect::from_center_size(slot, vec2(24.0, 24.0));
            egui::Image::new(&texture)
                .uv(crop(texture.resolution_vec2(), slot.size()))
                .corner_radius(4)
                .paint_at(ui, slot);
            left = slot.right() + 10.0;
        }
        let small = FontId::proportional(theme.font_size * 0.85);
        let right = rect.right_center() - vec2(12.0, 0.0);
        let meta = painter.text(right, Align2::RIGHT_CENTER, meta, small, theme.weak());
        self.text_line(
            ui,
            pos2(left, rect.center().y),
            meta.left() - left - 8.0,
            label,
        );
        response.clicked()
    }

    /// Un aperçu par thème, avec les affiches de vrais jeux.
    fn theme_cards(&mut self, ui: &mut Ui) {
        let covers: Vec<Option<TextureHandle>> = self
            .library
            .games
            .iter()
            .filter(|g| g.installed && self.library.shown(g))
            .filter_map(Game::cover)
            .take(3)
            .map(|path| self.covers.get(ui.ctx(), path, COVER_PIXELS))
            .collect();
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(14.0, 14.0);
            for (name, theme) in &self.themes {
                let (rect, response) = ui.allocate_exact_size(vec2(200.0, 118.0), Sense::click());
                if matches!(self.focus, Focus::First) {
                    self.focus = Focus::None;
                    response.request_focus();
                }
                let active = *name == self.library.theme;
                response.widget_info(|| {
                    egui::WidgetInfo::selected(Role::RadioButton, true, active, name)
                });
                let painter = ui.painter();
                let radius = theme.rounding.min(12);
                painter.rect_filled(rect, radius, theme.background.to_opaque());
                let side = rect.with_max_x(rect.left() + 42.0);
                let left_only = egui::CornerRadius {
                    ne: 0,
                    se: 0,
                    ..radius.into()
                };
                painter.rect_filled(side, left_only, theme.panel.to_opaque());
                for i in 0..3 {
                    let at = rect.min + vec2(10.0, 16.0 + 12.0 * i as f32);
                    let color = if i == 0 {
                        theme.accent
                    } else {
                        theme.text.gamma_multiply(0.25)
                    };
                    painter.rect_filled(Rect::from_min_size(at, vec2(22.0, 5.0)), 2, color);
                    let at = rect.min + vec2(54.0 + 46.0 * i as f32, 14.0);
                    let cover = Rect::from_min_size(at, vec2(40.0, 60.0));
                    if let Some(texture) = covers.get(i).cloned().flatten() {
                        egui::Image::new(&texture)
                            .uv(crop(texture.resolution_vec2(), cover.size()))
                            .corner_radius(radius.min(4))
                            .paint_at(ui, cover);
                    } else {
                        painter.rect_filled(cover, radius.min(4), theme.border());
                    }
                    if theme.noel {
                        noel::snow_cap(painter, cover);
                    }
                }
                let font = FontId::new(self.theme.font_size, theme::bold_family());
                let at = pos2(rect.left() + 54.0, rect.bottom() - 12.0);
                painter.text(at, Align2::LEFT_BOTTOM, name, font, theme.text);
                let stroke = if active || response.hovered() || response.has_focus() {
                    Stroke::new(if active { 3.0 } else { 1.5 }, self.theme.accent)
                } else {
                    Stroke::new(1.0, self.theme.border())
                };
                painter.rect_stroke(rect, radius, stroke, StrokeKind::Outside);
                if response.clicked() && !active {
                    chosen = Some(name.clone());
                }
            }
        });
        if let Some(name) = chosen {
            self.library.theme = name;
            self.load_theme(ui.ctx());
            self.save();
        }
    }

    fn setup_page(&mut self, ui: &mut Ui) {
        let title = if self.library.configured {
            "Plateformes et jeux"
        } else {
            "Bienvenue dans Gamarium"
        };
        ui.label(RichText::new(title).font(self.bold(2.2)));
        let hint = "Choisis ce que tu veux voir. Tout reste modifiable dans les réglages.";
        ui.colored_label(self.theme.weak(), hint);

        self.section(ui, "THÈME");
        ui.add_space(4.0);
        self.theme_cards(ui);

        let gap = 10.0;
        let columns = ((ui.available_width() / 260.0) as usize).max(1);
        let width = (ui.available_width() + gap) / columns as f32 - gap;
        let mut changed = false;

        self.section(ui, "PLATEFORMES");
        ui.add_space(4.0);
        let emulators = self.library.emulators.iter().map(|e| e.name.clone());
        let sources: Vec<String> = stores::STORES
            .into_iter()
            .map(String::from)
            .chain(emulators)
            .chain([MANUAL.into()])
            .filter(|s| {
                self.source_icon(s).is_some() || self.library.games.iter().any(|g| g.source == *s)
            })
            .collect();
        for line in sources.chunks(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for source in line {
                    let count = self
                        .library
                        .games
                        .iter()
                        .filter(|g| g.installed && g.source == *source)
                        .count();
                    let icon = self.source_icon(source);
                    let meta = match count {
                        0 => "Aucun jeu installé".into(),
                        1 => "1 jeu".into(),
                        n => format!("{n} jeux"),
                    };
                    let enabled = self.library.enabled(source);
                    if self.choice(ui, width, enabled, icon, source, &meta) {
                        if enabled {
                            self.library.disabled.push(source.clone());
                        } else {
                            self.library.disabled.retain(|d| d != source);
                        }
                        changed = true;
                    }
                }
            });
        }

        let mut games: Vec<usize> = (0..self.library.games.len())
            .filter(|&i| {
                let game = &self.library.games[i];
                game.installed && self.library.enabled(&game.source)
            })
            .collect();
        games.sort_by_cached_key(|&i| banners::plain(self.library.games[i].name()));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("JEUX")
                    .font(self.bold(0.8))
                    .color(self.theme.weak()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let all = games.iter().all(|&i| !self.library.games[i].hidden);
                let label = if all { "Tout décocher" } else { "Tout cocher" };
                if ui.button(label).clicked() {
                    for &i in &games {
                        self.library.games[i].hidden = all;
                    }
                    changed = true;
                }
            });
        });
        if self.scan.is_some() {
            ui.label("Analyse en cours…");
        }
        for line in games.chunks(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for &i in line {
                    let game = self.library.games[i].clone();
                    let icon = game.found.icon.clone();
                    let name = game.name();
                    if self.choice(ui, width, !game.hidden, icon, name, &game.source) {
                        self.library.games[i].hidden = !game.hidden;
                        changed = true;
                    }
                }
            });
        }
        if changed {
            self.save();
        }
    }

    fn setup_footer(&mut self, ui: &mut Ui) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let button = self.accent_button("Ouvrir ma bibliothèque");
            if ui.add(button.min_size(vec2(220.0, 40.0))).clicked() {
                self.library.configured = true;
                self.save();
                self.page = Page::Library;
            }
        });
    }

    fn game_page(&mut self, ui: &mut Ui, id: &str) {
        let Some(game) = self
            .library
            .games
            .iter()
            .find(|g| g.found.id == id)
            .cloned()
        else {
            self.page = Page::Library;
            return;
        };
        let margin = 32.0;
        let full = ui.available_width();
        let hero_height = (full * 0.32).clamp(200.0, 380.0);
        let (hero, _) = ui.allocate_exact_size(vec2(full, hero_height), Sense::hover());
        self.paint_hero(ui, hero, &game);
        let back = Rect::from_min_size(hero.min + vec2(16.0, 16.0), vec2(100.0, 34.0));
        let back = ui
            .new_child(egui::UiBuilder::new().max_rect(back))
            .add_sized(back.size(), egui::Button::new("←  Retour"));
        if back.on_hover_text("Échap").clicked() {
            self.page = Page::Library;
        }
        let overlap = 110.0;
        ui.add_space(-overlap);

        ui.horizontal_top(|ui| {
            ui.add_space(margin);
            let (cover, _) = ui.allocate_exact_size(vec2(180.0, 270.0), Sense::hover());
            match self.share(id) {
                Some(share) => self.paint_installing(ui, cover, &game, share),
                None => self.paint_cover(ui, cover, &game),
            }
            ui.painter().rect_stroke(
                cover,
                self.theme.rounding,
                Stroke::new(1.0, self.theme.border()),
                StrokeKind::Outside,
            );
            ui.add_space(20.0);
            ui.vertical(|ui| {
                ui.set_max_width((ui.available_width() - margin).max(200.0));
                ui.add_space(overlap - 50.0);
                let title = RichText::new(game.name()).font(self.bold(2.2));
                ui.add(egui::Label::new(title).truncate());
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| self.game_actions(ui, id, &game, false));
                ui.add_space(16.0);
                if self.share(id).is_some() {
                    self.download_card(ui, id);
                    ui.add_space(16.0);
                }
                self.account_picker(ui, &game.source);
                self.game_facts(ui, &game);
            });
        });
        ui.add_space(margin);
    }

    /// `menu` : clic droit, tout est à plat. Sur la page, les actions rares sont derrière « ⋯ ».
    fn game_actions(&mut self, ui: &mut Ui, id: &str, game: &Game, menu: bool) {
        let height = if menu { ROW_HEIGHT } else { BUTTON_HEIGHT };
        let installable = game.installable();
        let job = self.job.as_ref().filter(|j| j.id == id);
        // Pendant le téléchargement, « Pause » et « Arrêter » sont sur sa carte.
        let can_stop = job.is_some_and(|j| j.can_stop && !j.is_download());
        let working = job.map(|j| match (&j.progress, j.state.as_str()) {
            (Some(p), "") => format!("{} {}", j.verb(), downloads::percent(p.share())),
            _ => j.state.clone(),
        });
        let state = working.as_deref().or(self.play_state(id));
        let paused = self.paused.iter().find(|p| p.id == id);
        let resume = paused.map(|p| p.task.clone());
        // En pause, la croix de la carte propose déjà d'effacer.
        let partial = self.partials.get(id).cloned();
        let partial = partial.filter(|_| installable && resume.is_none());
        let label = state.unwrap_or(match (&resume, installable) {
            (Some(_), _) => "Reprendre",
            _ if partial.is_some() => "Reprendre",
            (None, true) => "Installer",
            (None, false) => "Jouer",
        });
        let main = self.accent_button(label).min_size(vec2(150.0, height));
        let playing = self.playing.iter().find(|p| p.id == id && p.started);
        let quit = playing.map(|p| p.quit.clone());
        let ready = quit.is_some() || state.is_none() && (game.installed || installable);
        let mut main = ui.add_enabled(ready, main);
        if quit.is_some() {
            main = main.on_hover_text(
                "Arrête le jeu tout de suite : ce qui n'est pas sauvegardé est perdu.",
            );
        }
        if ready && matches!(self.focus, Focus::First) {
            self.focus = Focus::None;
            main.request_focus();
        }
        let clicked = main.clicked();
        if let Some(quit) = quit {
            if clicked {
                let _ = quit.send(());
            }
        } else if clicked && let Some(task) = resume {
            self.start_job(ui.ctx(), id, task);
        } else if clicked && let Some(base) = partial.as_ref().and_then(|p| p.parent()) {
            self.start_job(ui.ctx(), id, epic::Task::Install(base.into()));
        } else if clicked
            && installable
            && let Some(dir) = self.default_dir(id)
        {
            self.installing = Some((id.into(), game.name().into(), dir));
        } else if clicked && installable {
            // Ouvre l'installation dans le launcher de la plateforme.
            self.report(library::launch(&game.found.launch));
        } else if clicked {
            self.play(ui.ctx(), id, None);
        }
        let button = |label: &str| egui::Button::new(label.to_owned()).min_size(vec2(0.0, height));
        if can_stop
            && ui.add(button("Arrêter")).clicked()
            && let Some(job) = &self.job
        {
            job.stop();
        }
        let busy = state.is_some();
        if menu {
            self.favorite_button(ui, id, game, "Favori");
            let others = self.accounts.iter();
            let others = others.filter(|a| game.installed && !a.current && id.starts_with(a.games));
            let mut chosen = None;
            for account in others {
                let hint = format!(
                    "{} se ferme, change de compte, puis lance le jeu.",
                    game.source
                );
                let button = button(&format!("Jouer avec {}", account.name));
                if ui.add_enabled(!busy, button).on_hover_text(hint).clicked() {
                    chosen = Some(account.login.clone());
                }
            }
            if chosen.is_some() {
                self.play(ui.ctx(), id, chosen);
            }
            ui.separator();
            self.rare_actions(ui, id, game, busy, partial);
        } else {
            self.favorite_button(ui, id, game, "");
            more(ui, height, |ui| {
                self.rare_actions(ui, id, game, busy, partial);
            });
        }
    }

    /// `label` vide : l'étoile seule.
    fn favorite_button(&mut self, ui: &mut Ui, id: &str, game: &Game, label: &str) {
        let star = if game.favorite { "★" } else { "☆" };
        let text = format!("{star}  {label}");
        let height = if label.is_empty() {
            BUTTON_HEIGHT
        } else {
            ROW_HEIGHT
        };
        let button = egui::Button::new(text.trim_end().to_owned())
            .selected(game.favorite)
            .min_size(vec2(height, height));
        let button = ui.add(button);
        button.widget_info(|| {
            egui::WidgetInfo::selected(Role::Button, true, game.favorite, "Favori")
        });
        let button = match label {
            "" => button.on_hover_text("Favori"),
            _ => button,
        };
        if button.clicked()
            && let Some(game) = self.game_mut(id)
        {
            game.favorite = !game.favorite;
            self.save();
        }
    }

    /// `busy` : le jeu tourne ou s'installe. `partial` : dossier d'une installation arrêtée.
    fn rare_actions(
        &mut self,
        ui: &mut Ui,
        id: &str,
        game: &Game,
        busy: bool,
        partial: Option<PathBuf>,
    ) {
        let installable = game.installable();
        let button =
            |label: &str| egui::Button::new(label.to_owned()).min_size(vec2(0.0, ROW_HEIGHT));
        if let Some(dir) = partial.filter(|_| !busy)
            && ui
                .add(button("Effacer les fichiers"))
                .on_hover_text(
                    "Efface ce qui a été téléchargé avant l'arrêt, pour libérer la place.",
                )
                .clicked()
        {
            let text = format!(
                "Effacer les fichiers déjà téléchargés de {} ?\n\n{}\n\nLe jeu reste sur ton compte {}.",
                game.name(),
                dir.display(),
                game.source
            );
            let answer = rfd::MessageDialog::new()
                .set_title("Effacer les fichiers")
                .set_description(text)
                .set_buttons(rfd::MessageButtons::YesNo)
                .show();
            if answer == rfd::MessageDialogResult::Yes {
                self.start_job(ui.ctx(), id, epic::Task::Discard);
            }
        }
        let has_epic = id.starts_with("epic:") && self.launchers.contains_key("Epic");
        let direct = ["epic:", "steam:", "riot:", "gog:"]
            .iter()
            .any(|s| id.starts_with(s));
        if direct && installable && !busy && self.launchers.contains_key(&game.source) {
            let hint = match has_epic {
                true => "Pour les jeux EA et Ubisoft, ou si l'installation directe échoue.",
                false => "Si l'installation directe échoue.",
            };
            let by_store = ui.add(button(&format!("Installer avec {}", game.source)));
            if by_store.on_hover_text(hint).clicked() {
                self.report(library::launch(&game.found.launch));
            }
        }
        if !installable && ui.add(button("Ouvrir le dossier")).clicked() {
            self.report(library::open_folder(&game.found.install_dir));
        }
        if has_epic && game.installed && !busy {
            let app = id.trim_start_matches("epic:");
            let direct = matches!(&game.found.launch, library::Launch::Uri(u) if u.starts_with(epic::PREFIX));
            let (label, hint) = match direct {
                false => (
                    "Ne plus passer par Epic",
                    "Tu te connectes une fois à Epic, puis Gamarium lance ce jeu lui-même.",
                ),
                true => (
                    "Repasser par Epic",
                    "Si le jeu ne marche pas sans le launcher Epic. Aucun fichier n'est supprimé.",
                ),
            };
            if ui.add(button(label)).on_hover_text(hint).clicked() {
                if !direct {
                    let task = epic::Task::Import(game.found.install_dir.clone());
                    self.start_job(ui.ctx(), id, task);
                } else if stores::epic_knows(app) {
                    self.start_job(ui.ctx(), id, epic::Task::Release);
                } else {
                    let text = "Ce jeu a été installé par Gamarium : Epic ne le connaît pas.";
                    self.messages.push(text.into());
                }
            }
        }
        let by_us = id.strip_prefix("gog:");
        let by_us = by_us.is_some_and(|app| self.gog.iter().any(|g| g == app));
        if by_us && game.installed && !busy {
            let update = ui.add(button("Mettre à jour"));
            if update
                .on_hover_text("Demande à GOG s'il y a une version plus récente, et l'installe.")
                .clicked()
            {
                self.start_job(ui.ctx(), id, epic::Task::Update);
            }
        }
        if game.is_rom() && ui.add(button("Renommer")).clicked() {
            self.renaming = Some((id.into(), game.name().into()));
        }
        let mut emulators = self.library.emulators.iter();
        if let Some(emulator) = emulators.find(|e| e.name == game.source)
            && ui.add(button("Réglages de l'émulateur")).clicked()
        {
            self.tuning = Some(emulator.clone());
        }
        if game.installed && !game.is_rom() {
            let hint = "Pour un jeu sans prise en charge des manettes, ou pour ajouter une touche.";
            let button = ui.add(button("Touches de la manette"));
            if button.on_hover_text(hint).clicked() {
                self.pad_game = Some(id.into());
            }
        }
        if ui.add(button("Mes listes")).clicked() {
            self.listing = Some((id.into(), String::new()));
        }
        if ui.add(button("Changer la jaquette")).clicked() {
            self.choose_cover(id);
        }
        ui.separator();
        let label = if game.hidden { "Afficher" } else { "Masquer" };
        if ui.add(button(label)).clicked()
            && let Some(game) = self.game_mut(id)
        {
            game.hidden = !game.hidden;
            self.save();
        }
        if game.source == MANUAL {
            let ready = self.scan.is_none();
            if ui.add_enabled(ready, button("Modifier")).clicked() {
                self.editing = Some(game.found.clone());
            }
            let remove = ui.add_enabled(ready, button("Retirer"));
            if remove
                .on_hover_text("Retire le jeu de Gamarium. Aucun fichier du jeu n'est supprimé.")
                .clicked()
            {
                self.removing = Some(id.into());
            }
        }
        let removable = id.starts_with("epic:") || id.starts_with("steam:") || by_us;
        if removable && game.installed {
            let button = ui.add_enabled(!busy, button("Désinstaller"));
            if button.clicked() {
                self.uninstall(ui.ctx(), id, game);
            }
        }
    }

    /// Compte ouvert. Un clic montre les autres, un second y passe, sans lancer de jeu.
    fn account_picker(&mut self, ui: &mut Ui, store: &str) {
        const WIDTH: f32 = 320.0;
        let games = match store {
            "Steam" => "steam:",
            "Riot" => "riot:",
            _ => return,
        };
        if !self.launchers.contains_key(store) {
            return;
        }
        let accounts = || self.accounts.iter().filter(|a| a.games == games);
        let current = accounts().find(|a| a.current);
        let busy = self.switching.is_some()
            || self.job.as_ref().is_some_and(|j| j.id.starts_with(games))
            || self
                .playing
                .iter()
                .any(|p| p.id.starts_with(games) && self.play_state(&p.id).is_some());
        let detail = match current {
            _ if self.switches(games) => "Changement de compte…".into(),
            Some(_) => format!("Compte {store} actuel"),
            None => "Choisis ou ajoute un compte".into(),
        };
        let picker = ui.add_enabled_ui(!busy, |ui| {
            self.account_row(ui, WIDTH, store, current, &detail, true)
        });
        let picker = picker
            .inner
            .on_hover_text(format!("Changer de compte {store}"))
            .on_disabled_hover_text("Attends la fin du jeu ou du téléchargement en cours.");
        let (mut chosen, mut removed) = (None, None);
        egui::Popup::menu(&picker).show(|ui| {
            ui.set_width(WIDTH);
            for account in accounts() {
                let detail = match account.current {
                    true => "Compte actuel",
                    false => "Un clic pour y passer",
                };
                if account.current {
                    self.account_row(ui, WIDTH, store, Some(account), detail, false);
                    continue;
                }
                ui.horizontal(|ui| {
                    let room = WIDTH - 80.0;
                    let row = self.account_row(ui, room, store, Some(account), detail, false);
                    if row.clicked() {
                        chosen = Some(account.login.clone());
                    }
                    if ui.button("Retirer").clicked() {
                        removed = Some((account.login.clone(), account.name.clone()));
                    }
                });
            }
            let add = egui::Button::new("+  Ajouter un compte");
            if ui.add(add.min_size(vec2(WIDTH, BUTTON_HEIGHT))).clicked() {
                chosen = Some(String::new());
            }
            let hint = match store {
                "Riot" => {
                    "Coche « Rester connecté » à la connexion : ensuite, un clic suffit pour \
                     y revenir. Ne clique pas sur « Se déconnecter » dans Riot : il faudrait \
                     retaper le mot de passe."
                }
                _ => {
                    "Coche « Se souvenir de moi » à la connexion : ensuite, un clic suffit pour \
                     y revenir."
                }
            };
            let hint = RichText::new(hint).size(self.theme.font_size * 0.85);
            ui.add(egui::Label::new(hint.color(self.theme.weak())).wrap());
        });
        if let Some(login) = chosen {
            self.change_account(ui.ctx(), games, login, session::switch_account);
        }
        if let Some((login, name)) = removed {
            let text = format!(
                "Retirer le compte {name} de {store} sur ce PC ?\n\nIl faudra te reconnecter pour y revenir. Le compte lui-même n'est pas supprimé."
            );
            let answer = rfd::MessageDialog::new()
                .set_title("Retirer un compte")
                .set_description(text)
                .set_buttons(rfd::MessageButtons::YesNo)
                .show();
            if answer == rfd::MessageDialogResult::Yes {
                self.change_account(ui.ctx(), games, login, session::forget_account);
            }
        }
        ui.add_space(12.0);
    }

    /// Initiale, pseudo et détail. `picker` : le bouton qui ouvre la liste, avec sa flèche.
    fn account_row(
        &self,
        ui: &mut Ui,
        width: f32,
        store: &str,
        account: Option<&stores::Account>,
        detail: &str,
        picker: bool,
    ) -> Response {
        let (rect, row) = ui.allocate_exact_size(vec2(width, 50.0), Sense::click());
        let name = account.map_or(format!("Compte {store}"), |a| a.name.clone());
        row.widget_info(|| {
            let label = format!("{name}, {detail}");
            egui::WidgetInfo::labeled(Role::Button, ui.is_enabled(), label)
        });
        let active = row.hovered() || row.has_focus();
        if picker || active {
            let border = match active {
                true => self.theme.accent,
                false => self.theme.border(),
            };
            ui.painter().rect(
                rect,
                self.theme.rounding,
                self.theme.card,
                Stroke::new(1.0, border),
                StrokeKind::Inside,
            );
        }
        let center = pos2(rect.left() + 26.0, rect.center().y);
        let (fill, text) = match account.is_some_and(|a| a.current) {
            true => (self.theme.accent, self.theme.on_accent()),
            false => (self.theme.border(), self.theme.text),
        };
        ui.painter().circle_filled(center, 17.0, fill);
        let initial = account.and_then(|a| a.name.chars().next()).unwrap_or('?');
        let initial = initial.to_uppercase().to_string();
        let middle = Align2::CENTER_CENTER;
        ui.painter()
            .text(center, middle, initial, self.bold(1.1), text);
        let left = rect.left() + 54.0;
        let room = rect.right() - left - 28.0;
        let title = RichText::new(name).font(self.bold(1.0));
        self.text_line(ui, pos2(left, center.y - 9.0), room, title);
        let detail = RichText::new(detail)
            .size(self.theme.font_size * 0.85)
            .color(self.theme.weak());
        self.text_line(ui, pos2(left, center.y + 10.0), room, detail);
        if picker {
            let at = pos2(rect.right() - 18.0, center.y);
            chevron(ui.painter(), at, 1.0, self.theme.weak());
        }
        row.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    fn game_facts(&mut self, ui: &mut Ui, game: &Game) {
        let played = match game.last_played {
            None => "Jamais".into(),
            Some(at) => match library::now().saturating_sub(at) / 86_400 {
                0 => "Il y a moins de 24 h".into(),
                1 => "Il y a 1 jour".into(),
                n => format!("Il y a {n} jours"),
            },
        };
        let weak = self.theme.weak();
        let card = Frame::new()
            .fill(self.theme.card)
            .stroke(Stroke::new(1.0, self.theme.border()))
            .corner_radius(self.theme.rounding)
            .inner_margin(16);
        let folder = card.show(ui, |ui| {
            egui::Grid::new("facts")
                .num_columns(2)
                .spacing(vec2(24.0, 10.0))
                .show(ui, |ui| {
                    ui.colored_label(weak, "Plateforme");
                    ui.label(&game.source);
                    ui.end_row();
                    ui.colored_label(weak, "État");
                    ui.label(if game.installed {
                        "Installé"
                    } else {
                        "Non installé"
                    });
                    ui.end_row();
                    ui.colored_label(weak, "Dernier lancement");
                    ui.label(played);
                    ui.end_row();
                    if let Some(minutes) = game.playtime() {
                        ui.colored_label(weak, "Temps de jeu");
                        ui.label(duration(minutes));
                        ui.end_row();
                    }
                    if let Some(size) = game.size.filter(|_| game.installed) {
                        ui.colored_label(weak, "Taille");
                        ui.label(size_text(size));
                        ui.end_row();
                    }
                    if !game.lists.is_empty() {
                        ui.colored_label(weak, "Listes");
                        ui.label(game.lists.join(", "));
                        ui.end_row();
                    }
                    if game.installable() {
                        return false;
                    }
                    ui.colored_label(weak, "Dossier");
                    let path = game.found.install_dir.display().to_string();
                    let link = ui.add(egui::Link::new(path));
                    ui.end_row();
                    link.clicked()
                })
                .inner
        });
        if folder.inner {
            self.report(library::open_folder(&game.found.install_dir));
        }
    }

    /// Bandeau fondu dans la page. Sans image, un dégradé de la couleur d'accent.
    fn paint_hero(&mut self, ui: &Ui, rect: Rect, game: &Game) {
        let background = self.theme.background.to_opaque();
        let texture = game
            .found
            .hero
            .as_ref()
            .and_then(|path| self.covers.get(ui.ctx(), path, HERO_PIXELS));
        let clear = background.gamma_multiply(0.0);
        match texture {
            Some(texture) => {
                let uv = crop_hero(texture.resolution_vec2(), rect.size());
                ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
                let fade = rect.with_min_y(rect.top() + rect.height() * 0.35);
                gradient(ui, fade, clear, background);
            }
            None => gradient(ui, rect, self.theme.accent.gamma_multiply(0.3), clear),
        }
    }

    fn paint_cover(&mut self, ui: &Ui, rect: Rect, game: &Game) {
        let texture = game
            .cover()
            .and_then(|path| self.covers.get(ui.ctx(), path, COVER_PIXELS));
        if let Some(texture) = texture {
            let image = texture.resolution_vec2();
            let uv = crop(image, rect.size());
            if uv.width() >= 0.85 {
                egui::Image::new(&texture)
                    .uv(uv)
                    .corner_radius(self.theme.rounding)
                    .paint_at(ui, rect);
                return;
            }
            // Boîte presque carrée (DS, 3DS) : entière et centrée, sur un fond flou tiré d'elle.
            ui.painter()
                .rect_filled(rect, self.theme.rounding, self.theme.card);
            let backdrop = game
                .cover()
                .and_then(|path| self.covers.get(ui.ctx(), path, BACKDROP_PIXELS));
            if let Some(backdrop) = backdrop {
                egui::Image::new(&backdrop)
                    .uv(uv)
                    .tint(Color32::from_gray(130))
                    .corner_radius(self.theme.rounding)
                    .paint_at(ui, rect);
            }
            let whole = vec2(rect.width(), rect.width() * image.y / image.x);
            egui::Image::new(&texture).paint_at(ui, Rect::from_center_size(rect.center(), whole));
            return;
        }
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, self.theme.rounding, self.theme.card);
        let icon = game
            .found
            .icon
            .as_ref()
            .and_then(|path| self.covers.get(ui.ctx(), path, ICON_PIXELS));
        if let Some(icon) = icon {
            let side = rect.width() * 0.45;
            let slot =
                Rect::from_center_size(rect.center() - vec2(0.0, side * 0.25), vec2(side, side));
            egui::Image::new(&icon)
                .corner_radius(self.theme.rounding)
                .paint_at(ui, slot);
        }
        let font = self.bold(1.05);
        let galley = painter.layout(
            game.name().to_owned(),
            font,
            self.theme.text,
            rect.width() - 24.0,
        );
        let pos = pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.bottom() - galley.size().y - 18.0,
        );
        painter.galley(pos, galley, self.theme.text);
    }

    fn library_menu(&mut self, ui: &mut Ui, emulator: Option<Emulator>) {
        let button =
            |label: &str| egui::Button::new(label.to_owned()).min_size(vec2(0.0, ROW_HEIGHT));
        ui.label(
            RichText::new("TRIER PAR")
                .font(self.bold(0.8))
                .color(self.theme.weak()),
        );
        for (sort, label) in [
            (Sort::Name, "Nom"),
            (Sort::Recent, "Joué récemment"),
            (Sort::Played, "Temps de jeu"),
            (Sort::Size, "Place sur le disque"),
            (Sort::Source, "Plateforme"),
        ] {
            let chosen = self.library.sort == sort;
            if ui.add(button(label).selected(chosen)).clicked() {
                self.library.sort = sort;
                self.save();
            }
        }
        ui.separator();
        if let Some(emulator) = emulator {
            let dir = &emulator.roms_dir;
            let open = ui.add(button("Ouvrir le dossier des jeux"));
            if open.on_hover_text(dir.display().to_string()).clicked() {
                self.report(library::open_folder(dir));
            }
            if ui.add(button("Réglages de l'émulateur")).clicked() {
                self.tuning = Some(emulator);
            }
            ui.separator();
        }
        if ui.add(button("Ajouter un jeu")).clicked() {
            self.add_game();
        }
        let ready = self.scan.is_none() && self.moving.is_none();
        if ui.add_enabled(ready, button("Actualiser")).clicked() {
            self.start_scan(ui.ctx());
        }
    }

    fn library_page(&mut self, ui: &mut Ui, games: &[usize]) {
        let title = match (&self.source, &self.show) {
            (Some(source), _) => source.clone(),
            (None, Show::All) => "Tous les jeux".into(),
            (None, Show::Hidden) => "Masqués".into(),
            (None, Show::List(list)) => list.clone(),
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).font(self.bold(1.7)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut emulators = self.library.emulators.iter();
                let emulator = emulators.find(|e| Some(&e.name) == self.source.as_ref());
                let emulator = emulator.cloned();
                more(ui, BUTTON_HEIGHT, |ui| self.library_menu(ui, emulator));
                let roulette = egui::Button::new("On joue à quoi ?");
                if ui
                    .add(roulette.min_size(vec2(0.0, BUTTON_HEIGHT)))
                    .clicked()
                {
                    self.roulette = Some(Roulette::new(&self.library, Pool::Installed, None));
                    self.page = Page::Roulette;
                }
                if self.scan.is_some() {
                    ui.colored_label(self.theme.weak(), "Analyse…");
                }
            });
        });
        ui.add_space(12.0);

        if games.is_empty() {
            let text = if self.scan.is_some() {
                "Analyse en cours…"
            } else if self.library.games.is_empty() {
                "Aucun jeu trouvé. Ajoute un jeu à la main, ou un émulateur dans les réglages."
            } else {
                "Aucun jeu ici."
            };
            ui.centered_and_justified(|ui| ui.label(text));
            return;
        }

        // Les jaquettes s'élargissent pour remplir la ligne ; marge pour la barre et les contours.
        let gap = self.theme.spacing;
        let available = ui.available_width() - 16.0;
        let columns = (((available + gap) / (self.theme.cover_width + gap)) as usize).max(1);
        let width = ((available + gap) / columns as f32 - gap).min(self.theme.cover_width * 1.5);
        let cell = vec2(width, width * 1.5 + self.theme.font_size * 2.0);
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        let sections = self.split(games);
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.set_max_width(available + 3.0);
                for (section, games) in sections.iter().enumerate() {
                    if games.is_empty() {
                        continue;
                    }
                    self.section_header(ui, section, games.len());
                    if !self.is_open(section) {
                        continue;
                    }
                    for line in games.chunks(columns) {
                        // Loin de l'écran, une ligne ne garde que sa place. Marge d'un écran : la
                        // sélection au clavier avance vers des affiches pas encore visibles.
                        let row = Rect::from_min_size(ui.cursor().min, vec2(available, cell.y));
                        let near = ui.clip_rect().expand2(vec2(0.0, ui.clip_rect().height()));
                        if !near.intersects(row) && !matches!(self.focus, Focus::Game(_)) {
                            ui.allocate_space(row.size());
                            continue;
                        }
                        ui.horizontal(|ui| {
                            ui.add_space(3.0 - gap.min(3.0));
                            for &i in line {
                                let game = self.library.games[i].clone();
                                let id = game.found.id.clone();
                                let card = ui.push_id(&id, |ui| self.card(ui, cell, &game)).inner;
                                card.context_menu(|ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.spacing_mut().button_padding.x = 10.0;
                                    self.game_actions(ui, &id, &game, true);
                                });
                                if card.clicked() {
                                    // Au clavier ou à la manette, « Jouer » est déjà sélectionné.
                                    if card.has_focus() {
                                        self.focus = Focus::First;
                                    }
                                    self.opened_at = ui.input(|i| i.time);
                                    self.page = Page::Game(id);
                                }
                            }
                        });
                    }
                }
            });
    }

    fn card(&mut self, ui: &mut Ui, size: egui::Vec2, game: &Game) -> Response {
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(Role::Button, true, game.name()));
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        let visible = ui.is_rect_visible(rect);
        let wanted = match &self.focus {
            Focus::None => false,
            Focus::First => visible,
            Focus::Game(id) => *id == game.found.id,
        };
        if wanted {
            self.focus = Focus::None;
            response.request_focus();
        }
        if !visible {
            return response;
        }
        let lit = response.hovered() || response.has_focus();
        let grow = ui.ctx().animate_bool(response.id, lit);
        let cover = Rect::from_min_size(rect.min, vec2(size.x, size.x * 1.5)).expand(3.0 * grow);
        if let Some(share) = self.share(&game.found.id) {
            self.paint_installing(ui, cover, game, share);
            let mut strip = cover;
            strip.min.y = cover.bottom() - 30.0;
            let shade = Color32::from_black_alpha(170);
            ui.painter().rect_filled(strip, self.theme.rounding, shade);
            let (at, text) = (strip.center(), downloads::percent(share));
            ui.painter().text(
                at,
                Align2::CENTER_CENTER,
                text,
                self.bold(1.0),
                Color32::WHITE,
            );
        } else {
            self.paint_cover(ui, cover, game);
            if !game.installed {
                ui.painter().rect_filled(
                    cover,
                    self.theme.rounding,
                    Color32::from_black_alpha(150),
                );
            }
        }
        let color = self.theme.border().lerp_to_gamma(self.theme.accent, grow);
        let stroke = Stroke::new(1.0 + grow, color);
        ui.painter()
            .rect_stroke(cover, self.theme.rounding, stroke, StrokeKind::Inside);
        if self.theme.noel {
            noel::snow_cap(ui.painter(), cover);
        }
        let center = (rect.top() + size.x * 1.5 + rect.bottom()) / 2.0;
        self.text_line(
            ui,
            pos2(rect.left() + 2.0, center),
            size.x - 4.0,
            game.name(),
        );
        response
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Réglages").font(self.bold(1.7)));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.set_min_height(26.0);
            let title = RichText::new("THÈME").font(self.bold(0.8));
            ui.label(title.color(self.theme.weak()));
            more(ui, 26.0, |ui| {
                if ui.button("Recharger les thèmes").clicked() {
                    self.load_theme(ui.ctx());
                }
                if ui.button("Ouvrir le dossier des thèmes").clicked() {
                    self.report(library::open_folder(&self.themes_dir()));
                }
            });
        });
        self.theme_cards(ui);

        self.section(ui, "BIBLIOTHÈQUE");
        ui.horizontal(|ui| {
            if ui.button("Choisir les plateformes et les jeux").clicked() {
                self.page = Page::Setup;
            }
        });

        self.section(ui, "COMPTES");
        self.account_picker(ui, "Steam");
        self.account_picker(ui, "Riot");
        ui.add_enabled_ui(self.job.is_none(), |ui| {
            ui.menu_button("Connecter Epic ou GOG", |ui| {
                for (id, store, hint) in [
                    (
                        "epic:",
                        "Epic",
                        "Ouvre la page de connexion d'Epic, pour jouer sans son launcher.",
                    ),
                    (
                        "gog:",
                        "GOG",
                        "Ouvre la page de connexion de GOG, pour installer tes jeux sans GOG Galaxy.",
                    ),
                ] {
                    if ui.button(store).on_hover_text(hint).clicked() {
                        self.start_job(ui.ctx(), id, epic::Task::Login);
                    }
                }
            });
        });

        self.section(ui, "PENDANT UNE PARTIE");
        let mut minimize = !self.library.stay_open;
        let mut close = !self.library.keep_launchers;
        let minimize_box = ui.checkbox(&mut minimize, "Réduire Gamarium, puis le rouvrir à la fin");
        let close_box = ui
            .checkbox(&mut close, "Fermer Steam ou Epic après la partie")
            .on_hover_text(
                "Seulement si Gamarium l'a ouvert. Un téléchargement en cours se termine d'abord. Epic : seulement avec « Se souvenir de moi ».",
            );
        if minimize_box.changed() || close_box.changed() {
            self.library.stay_open = !minimize;
            self.library.keep_launchers = !close;
            self.save();
        }

        self.section(ui, "ÉMULATEURS");
        ui.label("Gamarium ne fournit aucun jeu : utilise les copies de tes propres jeux.");
        let mut draft = std::mem::take(&mut self.draft);
        self.games_root_card(ui, &draft);
        // Retour sur Gamarium, peut-être après une installation.
        if self.detection.is_none()
            && draft.iter().any(|e| e.exe.as_os_str().is_empty())
            && ui.input(|i| i.events.contains(&egui::Event::WindowFocused(true)))
        {
            self.start_detection(ui.ctx());
        }
        let root = self.library.games_root();
        let mut removed = None;
        for (i, emulator) in draft.iter_mut().enumerate() {
            let preset = emulation::PRESETS.iter().find(|p| p.name == emulator.name);
            let open = self.open_emulator == Some(i);
            self.emulator_card().show(ui, |ui| {
                ui.set_width(ui.available_width().min(EMULATOR_WIDTH));
                ui.push_id(i, |ui| {
                    let name = match emulator.name.trim() {
                        "" => "Nouvel émulateur",
                        name => name,
                    };
                    let mut detail =
                        preset.map_or(String::new(), |p| format!("{}  ·  ", p.console));
                    if emulator.exe.as_os_str().is_empty() {
                        detail += "pas trouvé sur ce PC";
                    } else if emulator.roms_dir.as_os_str().is_empty() {
                        let dir = tidy::console_dir(&root, &emulator.name);
                        detail += &dir.display().to_string();
                    } else {
                        detail += &emulator.roms_dir.display().to_string();
                    }
                    let site = preset.and_then(|p| p.site);
                    let site = site.filter(|_| emulator.exe.as_os_str().is_empty());
                    let exe = emulator.exe.clone();
                    let row = self.emulator_row(ui, &exe, name, &detail, Some(open), |app, ui| {
                        if let Some(site) = site
                            && ui.button("Télécharger").on_hover_text(site).clicked()
                        {
                            app.report(library::launch(&Launch::Uri(site.into())));
                        }
                    });
                    if row.clicked() {
                        self.open_emulator = (!open).then_some(i);
                    }
                    if open {
                        ui.separator();
                        emulator_form(ui, emulator, preset.is_some(), &root);
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if !exe.as_os_str().is_empty()
                                && ui.button("Image et touches").clicked()
                            {
                                self.tuning = Some(emulator.clone());
                            }
                            let hint = "Aucun fichier n'est supprimé.";
                            if ui.button("Retirer").on_hover_text(hint).clicked() {
                                removed = Some(i);
                            }
                        });
                    }
                });
            });
        }
        if let Some(i) = removed {
            draft.remove(i);
            self.open_emulator = match self.open_emulator {
                Some(open) if open > i => Some(open - 1),
                Some(open) if open == i => None,
                open => open,
            };
        }
        self.detected_rows(ui, &mut draft);
        ui.horizontal_wrapped(|ui| {
            ui.menu_button("+  Ajouter un émulateur", |ui| {
                self.add_menu(ui, &mut draft)
            });
            if self.detection.is_some() {
                ui.label("Recherche des émulateurs installés…");
            }
        });
        if draft != self.library.emulators {
            ui.add_space(8.0);
            let problem = check(&draft).err();
            if let Some(problem) = &problem {
                ui.label(problem);
            }
            let ready = problem.is_none() && self.scan.is_none() && self.moving.is_none();
            let button = self.accent_button("Enregistrer et analyser");
            let (save, cancel) = ui
                .horizontal(|ui| {
                    let save = ui.add_enabled(ready, button).clicked();
                    (save, ui.button("Annuler les changements").clicked())
                })
                .inner;
            if cancel {
                draft = self.library.emulators.clone();
                self.open_emulator = None;
            } else if save {
                let dropped = self.library.dropped(&draft);
                if dropped.is_empty() {
                    self.save_emulators(&mut draft, ui.ctx());
                } else {
                    let lines = dropped.iter().map(|(name, games)| match games {
                        1 => format!("{name} : 1 jeu"),
                        n => format!("{name} : {n} jeux"),
                    });
                    self.dropping = Some(lines.collect::<Vec<_>>().join("\n"));
                }
            }
        }
        self.draft = draft;

        ui.add_space(14.0);
        ui.collapsing("Crédits des logos", |ui| {
            ui.label(include_str!("../assets/CREDITS.txt"));
        });
    }

    fn emulator_card(&self) -> Frame {
        Frame::new()
            .fill(self.theme.card)
            .stroke(Stroke::new(1.0, self.theme.border()))
            .corner_radius(self.theme.rounding)
            .inner_margin(12)
    }

    /// Icône, nom et détail à gauche, boutons à droite.
    /// `open` : la ligne entière se clique pour déplier ses réglages.
    fn emulator_row(
        &mut self,
        ui: &mut Ui,
        exe: &Path,
        name: &str,
        detail: &str,
        open: Option<bool>,
        buttons: impl FnOnce(&mut Self, &mut Ui),
    ) -> Response {
        let size = vec2(ui.available_width(), 40.0);
        let right = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(size, right, |ui| {
            // Avant les boutons : ils restent au-dessus et gardent leurs clics.
            let sense = open.map_or(Sense::hover(), |_| Sense::click());
            let mut row = ui.interact(ui.max_rect(), ui.unique_id().with("ligne"), sense);
            let active = open.is_some() && (row.hovered() || row.has_focus());
            let color = if active {
                self.theme.accent
            } else {
                self.theme.text
            };
            if let Some(open) = open {
                row = row.on_hover_cursor(egui::CursorIcon::PointingHand);
                row.widget_info(|| egui::WidgetInfo::selected(Role::Button, true, open, name));
                let (slot, _) = ui.allocate_exact_size(vec2(16.0, 40.0), Sense::hover());
                let turn = ui.ctx().animate_bool(row.id, open);
                chevron(ui.painter(), slot.center(), turn, color);
            }
            buttons(self, ui);
            let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
            let slot = Rect::from_min_size(rect.min, vec2(40.0, 40.0));
            if let Some(icon) = self.emulator_icon(ui.ctx(), exe, name) {
                egui::Image::new(&icon).paint_at(ui, slot);
            }
            let left = slot.right() + 12.0;
            let width = rect.right() - left - 8.0;
            let title = RichText::new(name).font(self.bold(1.1)).color(color);
            self.text_line(ui, pos2(left, rect.top() + 10.0), width, title);
            let detail = RichText::new(detail)
                .size(self.theme.font_size * 0.85)
                .color(self.theme.weak());
            self.text_line(ui, pos2(left, rect.bottom() - 9.0), width, detail);
            row
        })
        .inner
    }

    /// Émulateurs installés mais pas encore ajoutés.
    fn detected_rows(&mut self, ui: &mut Ui, draft: &mut Vec<Emulator>) {
        for (preset, exe) in self.detected.clone() {
            if draft.iter().any(|e| e.name == preset.name || e.exe == exe) {
                continue;
            }
            let detail = format!("{}  ·  trouvé sur ce PC", preset.console);
            self.emulator_card().show(ui, |ui| {
                ui.set_width(ui.available_width().min(EMULATOR_WIDTH));
                self.emulator_row(ui, &exe, preset.name, &detail, None, |_, ui| {
                    if ui.button("Ajouter").clicked() {
                        draft.push(Emulator {
                            exe: exe.clone(),
                            ..preset.emulator()
                        });
                    }
                });
            });
        }
    }

    fn add_menu(&mut self, ui: &mut Ui, draft: &mut Vec<Emulator>) {
        for preset in &emulation::PRESETS {
            if draft.iter().any(|e| e.name == preset.name) {
                continue;
            }
            let exe = self.detected.iter().find(|(p, _)| p.name == preset.name);
            let exe = exe.map(|(_, exe)| exe.clone()).unwrap_or_default();
            let label = format!("{}  ({})", preset.name, preset.console);
            let button = match self.emulator_icon(ui.ctx(), &exe, preset.name) {
                Some(icon) => {
                    let icon = egui::Image::new(&icon).fit_to_exact_size(vec2(20.0, 20.0));
                    ui.add(egui::Button::image_and_text(icon, label))
                }
                None => ui.button(label),
            };
            if button.clicked() {
                draft.push(Emulator {
                    exe,
                    ..preset.emulator()
                });
                self.open_emulator = Some(draft.len() - 1);
            }
        }
        if ui.button("Autre…").clicked() {
            draft.push(Emulator {
                args: "\"{ImagePath}\"".into(),
                ..Default::default()
            });
            self.open_emulator = Some(draft.len() - 1);
        }
        ui.separator();
        let ready = self.detection.is_none();
        if ui
            .add_enabled(ready, egui::Button::new("Rechercher à nouveau"))
            .clicked()
        {
            self.start_detection(ui.ctx());
        }
    }

    fn window_open(&self) -> bool {
        self.editing.is_some()
            || self.renaming.is_some()
            || self.listing.is_some()
            || self.installing.is_some()
            || self.tuning.is_some()
            || self.pad_game.is_some()
            || self.tidying.is_some()
            || self.dropping.is_some()
            || self.stopping.is_some()
            || self.job.as_ref().is_some_and(|j| j.login.is_some())
    }

    /// Faux : la fermeture demandée attend, ou le joueur a changé d'avis.
    fn may_close(&mut self) -> bool {
        // Steam et Riot téléchargent eux-mêmes : sans cet arrêt, ils continueraient, cachés.
        if let Some(job) = &mut self.job
            && job.is_download()
            && ["steam:", "riot:"].iter().any(|s| job.id.starts_with(s))
        {
            if !self.closing {
                (self.closing, job.paused) = (true, true);
                job.stop();
                let text = "Gamarium met le téléchargement en pause, puis se ferme.";
                self.messages.push(text.into());
            }
            return false;
        }
        let Some(playing) = self.playing.iter().find(|p| p.started) else {
            return true;
        };
        let mut games = self.library.games.iter();
        let game = games.find(|g| g.found.id == playing.id);
        let answer = rfd::MessageDialog::new()
            .set_title("Fermer Gamarium")
            .set_description(format!(
                "{} est ouvert : son temps de jeu ne sera plus compté tant que Gamarium est fermé.\n\nFermer quand même ?",
                game.map_or("Un jeu", |g| g.name())
            ))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        answer == rfd::MessageDialogResult::Yes
    }

    /// Touches valables partout, que la manette envoie aussi.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        const ARROWS: [egui::Key; 4] = [
            egui::Key::ArrowUp,
            egui::Key::ArrowDown,
            egui::Key::ArrowLeft,
            egui::Key::ArrowRight,
        ];
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            toggle_fullscreen(ctx);
        }
        if self.window_open() || self.typing || egui::Popup::is_any_open(ctx) {
            return;
        }
        // egui ne déplace la sélection que s'il y en a déjà une.
        if ctx.input(|i| ARROWS.iter().any(|k| i.key_pressed(*k)))
            && ctx.memory(|m| m.focused().is_none())
        {
            self.focus = Focus::First;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            match &self.page {
                Page::Game(id) => self.focus = Focus::Game(id.clone()),
                Page::Downloads | Page::Gifts | Page::Journal | Page::Roulette | Page::Settings => {
                }
                _ => return,
            }
            self.page = Page::Library;
        }
    }

    fn paint_background(&mut self, ui: &Ui) {
        let rect = ui.ctx().content_rect();
        ui.painter().rect_filled(rect, 0, self.theme.background);
        let texture = self
            .theme
            .background_image
            .as_ref()
            .and_then(|path| self.covers.get(ui.ctx(), path, BACKGROUND_PIXELS));
        if let Some(texture) = texture {
            let uv = crop(texture.resolution_vec2(), rect.size());
            ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
        }
    }
}

fn toggle_fullscreen(ctx: &egui::Context) {
    let on = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!on));
}

/// Section d'un jeu, indice dans `SECTIONS`. Un favori reste en favori, même non installé.
fn section_of(game: &Game) -> usize {
    match (game.favorite, game.installed) {
        (true, _) => 0,
        (false, true) => 1,
        (false, false) => 2,
    }
}

fn gradient(ui: &Ui, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    ui.painter().add(mesh);
}

fn size_text(bytes: u64) -> String {
    downloads::size_text(bytes as f64 / 1_048_576.0)
}

fn duration(minutes: u64) -> String {
    match minutes {
        0..60 => format!("{minutes} min"),
        _ => format!("{} h {:02}", minutes / 60, minutes % 60),
    }
}

/// Zone de l'image à afficher pour remplir `target` sans déformer.
fn crop(image: egui::Vec2, target: egui::Vec2) -> Rect {
    let scale = (target.x / image.x).max(target.y / image.y);
    Rect::from_center_size(pos2(0.5, 0.5), target / (image * scale))
}

/// Comme `crop`, mais garde le haut des images 16:9 (Epic) : au centre, leur logo serait coupé.
fn crop_hero(image: egui::Vec2, target: egui::Vec2) -> Rect {
    let uv = crop(image, target);
    if image.x < image.y * 2.0 {
        return uv.translate(vec2(0.0, -uv.top()));
    }
    uv
}

/// Vers la droite replié (`turn` = 0), tourne vers le bas en s'ouvrant (1).
fn chevron(painter: &egui::Painter, center: egui::Pos2, turn: f32, color: Color32) {
    let rotation = egui::emath::Rot2::from_angle(turn * std::f32::consts::FRAC_PI_2);
    let shape = [vec2(-1.75, -3.5), vec2(1.75, 0.0), vec2(-1.75, 3.5)];
    let points = shape.map(|p| center + rotation * p).to_vec();
    painter.line(points, Stroke::new(2.0, color));
}

fn pick_program(extensions: &[&str]) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("Programme", extensions)
        .pick_file()
}

fn file_name(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into()
}

fn parent(path: &Path) -> PathBuf {
    path.parent().unwrap_or(path).into()
}

fn game_form(ui: &mut Ui, found: &mut Found) {
    let Launch::Exe { path, args, dir } = &mut found.launch else {
        return;
    };
    egui::Grid::new("jeu").num_columns(2).show(ui, |ui| {
        for (label, value, hint) in [
            ("Nom", &mut found.name, "Sert à trouver l'affiche"),
            ("Arguments", args, "Facultatif"),
        ] {
            let label = ui.label(label);
            let edit = egui::TextEdit::singleline(value)
                .hint_text(hint)
                .desired_width(320.0);
            ui.add(edit).labelled_by(label.id);
            ui.end_row();
        }
        ui.label("Programme");
        if ui.button(path_label(path)).clicked()
            && let Some(picked) = pick_program(&["exe", "bat"])
        {
            *dir = parent(&picked);
            found.install_dir = dir.clone();
            found.icon = Some(picked.clone());
            *path = picked;
        }
        ui.end_row();
    });
}

fn create_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("{} : {e}", dir.display()))
}

/// Un émulateur connu est déjà réglé : ses options restent repliées.
fn emulator_form(ui: &mut Ui, emulator: &mut Emulator, known: bool, root: &Path) {
    if known && emulator.exe.as_os_str().is_empty() {
        ui.label("Installe-le, puis reviens ici : Gamarium le trouve tout seul.");
        ui.label("Déjà installé mais pas trouvé ? Choisis son fichier .exe.");
    }
    egui::Grid::new("form").num_columns(2).show(ui, |ui| {
        ui.label("Émulateur (.exe)");
        if path_button(ui, &emulator.exe).clicked()
            && let Some(path) = pick_program(&["exe"])
        {
            emulator.exe = path;
        }
        ui.end_row();
        ui.label("Dossier des jeux");
        let dir = match emulator.roms_dir.as_os_str().is_empty() {
            true => tidy::console_dir(root, &emulator.name),
            false => emulator.roms_dir.clone(),
        };
        if path_button(ui, &dir).clicked()
            && let Some(path) = rfd::FileDialog::new().pick_folder()
        {
            emulator.roms_dir = path;
        }
        ui.end_row();
    });
    egui::CollapsingHeader::new("Options avancées")
        .default_open(!known)
        .show(ui, |ui| {
            if known {
                ui.label("Déjà réglé pour cet émulateur : rien à changer.");
            }
            ui.label("Arguments : options données à l'émulateur quand il lance un jeu.");
            ui.label("{ImagePath} est remplacé par le chemin du jeu : ne pas l'enlever.");
            ui.label("Extensions : types de fichiers reconnus comme des jeux.");
            egui::Grid::new("options").num_columns(2).show(ui, |ui| {
                text_row(ui, "Nom", &mut emulator.name, "PCSX2");
                let hint = "-batch \"{ImagePath}\"";
                text_row(ui, "Arguments", &mut emulator.args, hint);
                text_row(ui, "Extensions", &mut emulator.extensions, "iso, chd, cue");
            });
        });
}

/// Largeur fixe : un long chemin est coupé, et visible en entier au survol.
fn path_button(ui: &mut Ui, path: &Path) -> Response {
    let label = path_label(path);
    let button = egui::Button::new(&label).truncate().right_text("");
    let size = vec2(FIELD_WIDTH, FIELD_HEIGHT);
    ui.add_sized(size, button).on_hover_text(label)
}

fn text_row(ui: &mut Ui, label: &str, value: &mut String, hint: &str) {
    let label = ui.label(label);
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(FIELD_WIDTH),
    )
    .labelled_by(label.id);
    ui.end_row();
}

fn path_label(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        "Choisir…".into()
    } else {
        path.display().to_string()
    }
}

/// Le nom sert d'identifiant de plateforme : il doit être présent et unique.
fn check(emulators: &[Emulator]) -> Result<(), String> {
    for (i, e) in emulators.iter().enumerate() {
        let same = |name: &str| name.eq_ignore_ascii_case(&e.name);
        if e.name.trim().is_empty() || e.extensions.trim().is_empty() {
            return Err("Donne un nom et des extensions à chaque émulateur.".into());
        }
        if e.exe.as_os_str().is_empty() {
            return Err(format!(
                "{} n'est pas trouvé : installe-le, ou choisis son fichier .exe.",
                e.name
            ));
        }
        if stores::STORES.into_iter().chain([MANUAL]).any(same)
            || emulators[..i].iter().any(|o| same(&o.name))
        {
            return Err(format!("Le nom {} est déjà utilisé.", e.name));
        }
        if !e.args.contains("{ImagePath}") {
            return Err(format!(
                "{} : {{ImagePath}} manque dans les arguments.",
                e.name
            ));
        }
    }
    Ok(())
}

impl eframe::App for App {
    /// Appelé même quand la fenêtre est réduite.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.finish_scan(ctx);
        self.finish_sizes();
        self.finish_gifts();
        self.finish_images();
        self.finish_detection();
        self.finish_switch();
        self.finish_moving(ctx);
        self.join_games(ctx);
        self.follow_games(ctx);
        self.follow_job(ctx);
        if self.closing && self.job.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if ctx.input(|i| i.viewport().close_requested()) && !self.may_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        // Fermer maintenant laisserait la bibliothèque sur les anciens chemins.
        if self.moving.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            let text = "Réorganisation des jeux en cours : ferme Gamarium quand elle est finie.";
            if !self.messages.iter().any(|m| m == text) {
                self.messages.push(text.into());
            }
        }
        if self.job.as_ref().is_some_and(|j| !j.can_stop)
            && ctx.input(|i| i.viewport().close_requested())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            let text = "Désinstallation en cours : ferme Gamarium quand elle est finie.";
            if !self.messages.iter().any(|m| m == text) {
                self.messages.push(text.into());
            }
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.capture.is_some() {
            // La touche attendue ne doit rien faire d'autre dans la fenêtre.
            self.pad.try_iter().for_each(drop);
            input.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::Text(_)
                        | egui::Event::Key { pressed: true, .. }
                        | egui::Event::PointerButton { pressed: true, .. }
                )
            });
        }
        if let Some(view) = &self.pad_view {
            // Ici, un bouton de la manette se choisit, et la touche tapée est pour le jeu.
            self.pad.try_iter().for_each(drop);
            let typing = self.pad_game.is_some() && view.selected.is_some();
            input.events.retain(|event| match event {
                egui::Event::Key {
                    pressed, repeat, ..
                } => !pressed || !typing && !repeat,
                egui::Event::Text(_) => !typing,
                _ => true,
            });
        }
        for key in self.pad.try_iter() {
            input
                .events
                .extend([true, false].map(|pressed| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }));
        }
    }

    fn on_exit(&mut self) {
        // Une touche tenue par la manette resterait enfoncée dans Windows.
        padkeys::follow(None);
        thread::sleep(Duration::from_millis(20));
        if let Some(job) = &self.job {
            job.stop();
        }
        if self.unsaved > 0 {
            self.save();
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.shortcuts(ui.ctx());
        // Peut-être après une connexion dans Steam ou Riot.
        if ui.input(|i| i.events.contains(&egui::Event::WindowFocused(true))) {
            self.accounts = stores::accounts();
            self.refresh_gifts(ui.ctx());
        }
        self.covers.update(ui.ctx());
        self.paint_background(ui);

        let games = self.visible_games();
        let panel = Frame::new().fill(self.theme.panel).inner_margin(14);
        let page = self.page.clone();
        if page == Page::Setup {
            egui::Panel::bottom("setup")
                .frame(panel)
                .show(ui, |ui| self.setup_footer(ui));
        } else {
            egui::Panel::left("sidebar")
                .default_size(270.0)
                .size_range(220.0..=420.0)
                .frame(panel)
                .show(ui, |ui| self.sidebar(ui, &games));
        }
        if !self.messages.is_empty() {
            egui::Panel::bottom("messages").frame(panel).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .show(ui, |ui| {
                        for message in &self.messages {
                            ui.label(message);
                        }
                    });
                if ui.button("Fermer").clicked() {
                    self.messages.clear();
                }
            });
        }
        if self.theme.noel {
            noel::paint(ui.ctx(), ui.available_rect_before_wrap());
        }
        let margin = if matches!(page, Page::Game(_)) { 0 } else { 24 };
        let time = ui.input(|i| i.time);
        if self.shown.0 != page {
            self.shown = (page.clone(), time);
        }
        let fade = ((time - self.shown.1) / FADE).clamp(0.0, 1.0) as f32;
        let fade = if noel::animations_enabled() {
            fade
        } else {
            1.0
        };
        egui::CentralPanel::no_frame()
            .frame(Frame::new().inner_margin(margin))
            .show(ui, |ui| {
                if fade < 1.0 {
                    ui.set_opacity(fade);
                    ui.ctx().request_repaint();
                }
                match &page {
                    Page::Setup => {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .show(ui, |ui| self.setup_page(ui));
                    }
                    Page::Library => self.library_page(ui, &games),
                    Page::Game(id) => {
                        egui::ScrollArea::vertical()
                            .id_salt(id)
                            .auto_shrink(false)
                            .show(ui, |ui| self.game_page(ui, id));
                        // Le second clic d'un double-clic sur l'affiche tombe ici : il lance le jeu,
                        // et n'atteint pas les boutons qui viennent d'apparaître dessous.
                        if ui.input(|i| i.time) < self.opened_at + DOUBLE_CLICK {
                            let id_salt = ui.scope_id().with("double-clic");
                            let second = ui.interact(ui.max_rect(), id_salt, Sense::click());
                            if second.double_clicked() {
                                self.play(ui.ctx(), id, None);
                            }
                            let wait = Duration::from_secs_f64(DOUBLE_CLICK);
                            ui.ctx().request_repaint_after(wait);
                        }
                    }
                    Page::Downloads => {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .show(ui, |ui| self.downloads_page(ui));
                    }
                    Page::Gifts => {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .show(ui, |ui| self.gifts_page(ui));
                    }
                    Page::Settings => {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .show(ui, |ui| self.settings_page(ui));
                    }
                    Page::Journal => {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .show(ui, |ui| self.journal_page(ui));
                    }
                    Page::Roulette => self.roulette_page(ui),
                }
            });
        self.edit_window(ui.ctx());
        self.rename_window(ui.ctx());
        self.lists_window(ui.ctx());
        self.install_window(ui.ctx());
        self.stop_window(ui.ctx());
        self.login_window(ui.ctx());
        self.tuning_window(ui.ctx());
        self.pad_window(ui.ctx());
        self.tidy_window(ui.ctx());
        self.drop_window(ui.ctx());
        self.typing = ui.ctx().text_edit_focused();
        if let Some(id) = self.removing.take() {
            self.remove_game(&id);
        }
    }
}

/// Cadre d'une grande fenêtre.
fn roomy(ctx: &egui::Context) -> Frame {
    Frame::popup(&ctx.global_style()).inner_margin(24.0)
}

/// Largeur de la manette dessinée, réduite si la fenêtre n'a pas la place. `rest` : hauteur du
/// titre, des choix et des boutons.
fn pad_width(ui: &Ui, rest: f32) -> f32 {
    let screen = ui.ctx().content_rect().size();
    let by_height = (screen.y - rest) * padview::SIZE.x / padview::SIZE.y;
    let room = by_height.max(620.0).min(screen.x - 80.0);
    room.min(padview::SIZE.x)
}

/// Bouton « ⋯ » : les actions rares restent dans son menu.
fn more(ui: &mut Ui, height: f32, add: impl FnOnce(&mut Ui)) {
    let button = egui::Button::new("⋯").min_size(vec2(height, height));
    let menu = egui::containers::menu::MenuButton::from_button(button);
    let (button, _) = menu.ui(ui, |ui| {
        ui.set_min_width(220.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.spacing_mut().button_padding.x = 10.0;
        ui.spacing_mut().interact_size.y = ROW_HEIGHT;
        add(ui);
    });
    button.widget_info(|| egui::WidgetInfo::labeled(Role::Button, true, "Plus d'actions"));
}

/// Petit bouton d'une liste de choix.
fn chip(ui: &mut Ui, label: &str, selected: bool) -> bool {
    let button = egui::Button::new(label).selected(selected);
    ui.add(button.min_size(vec2(38.0, 30.0))).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emulator_names_are_unique() {
        let ok = Emulator {
            name: "PCSX2".into(),
            exe: "a.exe".into(),
            args: "\"{ImagePath}\"".into(),
            roms_dir: "roms".into(),
            extensions: "iso".into(),
        };
        assert!(check(std::slice::from_ref(&ok)).is_ok());
        assert!(
            check(&[
                ok.clone(),
                Emulator {
                    name: "pcsx2".into(),
                    ..ok.clone()
                }
            ])
            .is_err()
        );
        assert!(
            check(&[Emulator {
                name: "steam".into(),
                ..ok.clone()
            }])
            .is_err()
        );
        assert!(
            check(&[Emulator {
                args: String::new(),
                ..ok
            }])
            .is_err()
        );
    }

    #[test]
    fn presets_are_valid() {
        let emulators = emulation::PRESETS.each_ref().map(|p| Emulator {
            exe: "a.exe".into(),
            roms_dir: "roms".into(),
            ..p.emulator()
        });
        assert_eq!(check(&emulators), Ok(()));
    }

    #[test]
    fn games_go_to_one_section() {
        let section = |favorite: bool, installed: bool| {
            let game = serde_json::json!({
                "id": "1", "name": "A", "install_dir": "", "launch": { "Uri": "x" },
                "source": "Steam", "installed": installed, "favorite": favorite,
            });
            SECTIONS[section_of(&serde_json::from_value(game).unwrap())]
        };
        assert_eq!(section(false, true), "TOUS LES JEUX");
        assert_eq!(section(false, false), "JEUX NON INSTALLÉS");
        assert_eq!(section(true, true), "FAVORIS");
        assert_eq!(section(true, false), "FAVORIS");
    }

    #[test]
    fn crop_keeps_proportions() {
        let uv = crop_hero(vec2(1600.0, 900.0), vec2(1600.0, 450.0));
        assert_eq!((uv.top(), uv.bottom()), (0.0, 0.5));
        let uv = crop_hero(vec2(1600.0, 400.0), vec2(1600.0, 200.0));
        assert_eq!((uv.top(), uv.bottom()), (0.25, 0.75));
        let uv = crop(vec2(200.0, 100.0), vec2(100.0, 100.0));
        assert_eq!((uv.width(), uv.height()), (0.5, 1.0));
    }
}

#![windows_subsystem = "windows"]

mod banners;
mod covers;
mod emulation;
mod library;
mod noel;
mod pad;
mod rom_icon;
mod session;
mod stores;
mod theme;
mod tidy;

use covers::Covers;
use eframe::egui::{
    self, Align2, Color32, FontId, Frame, Rect, Response, RichText, Role, Sense, Stroke,
    StrokeKind, TextWrapMode, TextureHandle, Ui, WidgetText, pos2, vec2,
};
use emulation::Preset;
use library::{Emulator, Found, Game, Launch, Library, MANUAL, Scan, Sort};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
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
/// Délai pendant lequel « Jouer » reste bloqué si le jeu n'est pas encore apparu.
const LAUNCHING: Duration = Duration::from_secs(30);
/// Secondes laissées au second clic d'un double-clic sur une affiche.
const DOUBLE_CLICK: f64 = 0.4;
const SECTIONS: [&str; 3] = ["FAVORIS", "TOUS LES JEUX", "JEUX NON INSTALLÉS"];

#[derive(Clone, Copy, PartialEq)]
enum Show {
    All,
    Hidden,
}

/// Partie lancée depuis Gamarium.
struct Playing {
    id: String,
    events: Receiver<session::Event>,
    started: bool,
    /// Lancement accepté par Windows. Avant, Steam change peut-être de compte.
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
    Settings,
}

/// Ligne de la liste de gauche.
#[derive(Clone, Copy)]
enum Line {
    /// Titre « PLATEFORMES » ou « ÉMULATEURS ».
    Title(&'static str),
    /// Indice de la plateforme.
    Source(usize),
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
    /// Secondes de jeu pas encore enregistrées.
    unsaved: u64,
    /// Comptes Steam connectés sur ce PC.
    accounts: Vec<stores::Account>,
    pad: Receiver<egui::Key>,
    focus: Focus,
    /// Un champ de texte avait la saisie à l'image précédente.
    typing: bool,
    /// Heure d'ouverture d'une page par un clic sur une affiche.
    opened_at: f64,
    /// Émulateurs dont le retrait attend une confirmation.
    dropping: Option<String>,
    page: Page,
    search: String,
    show: Show,
    source: Option<String>,
    messages: Vec<String>,
    /// Copie de travail des émulateurs, appliquée par « Enregistrer ».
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
            unsaved: 0,
            accounts: Vec::new(),
            pad: pad::listen(ctx.clone()),
            focus: Focus::None,
            typing: false,
            opened_at: f64::NEG_INFINITY,
            dropping: None,
            page,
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
            tidying: None,
            moving: None,
            removing: None,
        };
        app.load_theme(ctx);
        app.start_scan(ctx);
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

    fn finish_scan(&mut self) {
        let Some(receiver) = &self.scan else { return };
        match receiver.try_recv() {
            Ok(scans) => {
                for error in self.library.apply(scans) {
                    if !self.messages.contains(&error) {
                        self.messages.push(error);
                    }
                }
                self.accounts = stores::steam_accounts();
                self.save();
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => self.messages.push("L'analyse a échoué.".into()),
        }
        self.scan = None;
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

    /// `account` : compte Steam à connecter d'abord. `None` garde le compte actuel.
    fn play(&mut self, ctx: &egui::Context, id: &str, account: Option<String>) {
        if self.play_state(id).is_some() {
            return;
        }
        let close_launcher = !self.library.keep_launchers;
        let stay_open = self.library.stay_open;
        let Some(game) = self.game_mut(id).filter(|g| g.installed) else {
            return;
        };
        let wake = ctx.clone();
        let events = session::play(&game.found, account, close_launcher, move |event| {
            match event {
                session::Event::Started if !stay_open => minimize(true),
                session::Event::Ended if !stay_open => minimize(false),
                _ => {}
            }
            wake.request_repaint();
        });
        self.playing.retain(|p| p.id != id);
        self.playing.push(Playing {
            id: id.into(),
            events,
            started: false,
            opened: None,
        });
    }

    /// Texte de « Jouer » pendant une partie. Un jeu jamais apparu peut être relancé.
    fn play_state(&self, id: &str) -> Option<&'static str> {
        let playing = self.playing.iter().find(|p| p.id == id)?;
        if playing.started {
            return Some("En cours");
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
                        self.accounts = stores::steam_accounts();
                        if let Some(game) = self.game_mut(&p.id) {
                            game.last_played = Some(library::now());
                        }
                        self.save();
                    }
                    Ok(session::Event::Failed(e)) => {
                        self.messages.push(e);
                        return false;
                    }
                    Ok(session::Event::Started) => p.started = true,
                    Ok(session::Event::Played(time)) => {
                        if let Some(game) = self.game_mut(&p.id) {
                            game.counted += time.as_secs();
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
        // Une coupure de courant ne fait perdre qu'une minute.
        if self.unsaved >= 60 || ended && self.unsaved > 0 {
            self.unsaved = 0;
            self.save();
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
                "Mets tout dedans, puis clique sur « Réorganiser » : \
                 chaque jeu va dans le dossier de sa console.",
            );
            ui.horizontal(|ui| {
                if path_button(ui, &root).clicked()
                    && let Some(picked) = rfd::FileDialog::new().pick_folder()
                {
                    self.library.games_root = picked;
                    self.save();
                }
                if ui.button("Ouvrir").clicked() {
                    let result = create_dir(&root).and_then(|()| library::open_folder(&root));
                    self.report(result);
                }
            });
            if self.moving.is_some() {
                ui.label("Réorganisation en cours, laisse Gamarium ouvert…");
                return;
            }
            let saved = !draft.is_empty() && draft == self.library.emulators;
            let button = egui::Button::new("Réorganiser mes dossiers de jeux");
            if ui
                .add_enabled(saved && self.scan.is_none(), button)
                .on_hover_text("Montre d'abord ce qui va bouger. Rien n'est supprimé.")
                .on_disabled_hover_text("Ajoute un émulateur et enregistre d'abord.")
                .clicked()
            {
                self.plan_tidy();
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

    /// Indices des jeux à afficher, filtrés et triés.
    fn visible_games(&self) -> Vec<usize> {
        let search = banners::key(&self.search);
        let library = &self.library;
        let games = &library.games;
        let mut visible: Vec<usize> = (0..games.len())
            .filter(|&i| {
                let g = &games[i];
                (match self.show {
                    Show::All => library.shown(g),
                    Show::Hidden => g.hidden && library.enabled(&g.source),
                }) && self.source.as_ref().is_none_or(|s| *s == g.source)
                    && banners::key(g.name()).contains(&search)
            })
            .collect();
        visible.sort_by_cached_key(|&i| {
            let g = &games[i];
            let name = g.name().to_lowercase();
            let (recent, source) = match library.sort {
                Sort::Name => (0, None),
                Sort::Recent => (u64::MAX - g.last_played.unwrap_or(0), None),
                Sort::Played => (u64::MAX - g.playtime().unwrap_or(0), None),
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
                let mut games = self.library.games.iter();
                let game = games.find(|g| g.source == source && source == MANUAL)?;
                game.found.icon.clone()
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
        let footer = 2.0 * ROW_HEIGHT + 22.0;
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
                    // Le menu ouvert reste sur son jeu si la liste change.
                    let row = ui.push_id(&id, |ui| {
                        if !game.installed {
                            ui.multiply_opacity(0.55);
                        }
                        self.row(ui, active, icon, game.name(), "")
                    });
                    let row = row.inner;
                    row.context_menu(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.spacing_mut().button_padding.x = 10.0;
                        self.game_actions(ui, &id, &game, ROW_HEIGHT);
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
            self.draft = self.library.emulators.clone();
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
        games.sort_by_cached_key(|&i| self.library.games[i].name().to_lowercase());
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("JEUX")
                    .font(self.bold(0.8))
                    .color(self.theme.weak()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (label, hidden) in [("Tout décocher", true), ("Tout cocher", false)] {
                    if ui.button(label).clicked() {
                        for &i in &games {
                            self.library.games[i].hidden = hidden;
                        }
                        changed = true;
                    }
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
            self.paint_cover(ui, cover, &game);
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
                ui.horizontal_wrapped(|ui| self.game_actions(ui, id, &game, 38.0));
                ui.add_space(16.0);
                self.game_facts(ui, &game);
            });
        });
        ui.add_space(margin);
    }

    fn game_actions(&mut self, ui: &mut Ui, id: &str, game: &Game, height: f32) {
        let installable = game.installable();
        let state = self.play_state(id);
        let label = state.unwrap_or(if installable { "Installer" } else { "Jouer" });
        let main = self.accent_button(label).min_size(vec2(150.0, height));
        let ready = state.is_none() && (game.installed || installable);
        let main = ui.add_enabled(ready, main);
        if ready && matches!(self.focus, Focus::First) {
            self.focus = Focus::None;
            main.request_focus();
        }
        let clicked = main.clicked();
        if clicked && installable {
            // Ouvre l'installation dans le launcher de la plateforme.
            self.report(library::launch(&game.found.launch));
        } else if clicked {
            self.play(ui.ctx(), id, None);
        }
        let button = |label: &str| egui::Button::new(label.to_owned()).min_size(vec2(0.0, height));
        if game.installed && id.starts_with("steam:") {
            let others = self.accounts.iter().filter(|a| !a.current);
            let mut chosen = None;
            for account in others {
                let label = format!("Jouer avec {}", account.name);
                let button = ui
                    .add_enabled(state.is_none(), button(&label))
                    .on_hover_text("Steam se ferme, change de compte, puis lance le jeu.");
                if button.clicked() {
                    chosen = Some(account.login.clone());
                }
            }
            if chosen.is_some() {
                self.play(ui.ctx(), id, chosen);
            }
        }
        let label = if game.favorite {
            "★  Favori"
        } else {
            "☆  Favori"
        };
        if ui.add(button(label).selected(game.favorite)).clicked()
            && let Some(game) = self.game_mut(id)
        {
            game.favorite = !game.favorite;
            self.save();
        }
        if !installable && ui.add(button("Ouvrir le dossier")).clicked() {
            self.report(library::open_folder(&game.found.install_dir));
        }
        if game.is_rom() && ui.add(button("Renommer")).clicked() {
            self.renaming = Some((id.into(), game.name().into()));
        }
        if ui.add(button("Changer la jaquette")).clicked() {
            self.choose_cover(id);
        }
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
    }

    fn game_facts(&mut self, ui: &mut Ui, game: &Game) {
        let played = match game.last_played {
            None => "Jamais depuis Gamarium".into(),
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

    fn library_page(&mut self, ui: &mut Ui, games: &[usize]) {
        let title = match (&self.source, self.show) {
            (Some(source), _) => source.clone(),
            (None, Show::All) => "Tous les jeux".into(),
            (None, Show::Hidden) => "Masqués".into(),
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).font(self.bold(1.7)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let scanning = self.scan.is_some();
                let label = if scanning {
                    "Analyse…"
                } else {
                    "⟲  Actualiser"
                };
                if ui
                    .add_enabled(!scanning && self.moving.is_none(), egui::Button::new(label))
                    .clicked()
                {
                    self.start_scan(ui.ctx());
                }
                if ui.button("+  Ajouter un jeu").clicked() {
                    self.add_game();
                }
                let sorts = [
                    (Sort::Name, "Nom"),
                    (Sort::Recent, "Joué récemment"),
                    (Sort::Played, "Temps de jeu"),
                    (Sort::Source, "Plateforme"),
                ];
                let current = sorts
                    .iter()
                    .find(|(s, _)| *s == self.library.sort)
                    .map_or("", |(_, l)| l);
                egui::ComboBox::from_id_salt("sort")
                    .selected_text(format!("Trier : {current}"))
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for (sort, label) in sorts {
                            let row = ui.selectable_value(&mut self.library.sort, sort, label);
                            if row.changed() {
                                self.save();
                            }
                        }
                    });
            });
        });
        let mut emulators = self.library.emulators.iter();
        let emulator = emulators.find(|e| Some(&e.name) == self.source.as_ref());
        if let Some(dir) = emulator.map(|e| e.roms_dir.clone())
            && ui
                .button("Ouvrir le dossier des jeux")
                .on_hover_text(dir.display().to_string())
                .clicked()
        {
            self.report(library::open_folder(&dir));
        }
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
                        ui.horizontal(|ui| {
                            ui.add_space(3.0 - gap.min(3.0));
                            for &i in line {
                                let game = self.library.games[i].clone();
                                let id = game.found.id.clone();
                                let card = ui.push_id(&id, |ui| self.card(ui, cell, &game)).inner;
                                card.context_menu(|ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.spacing_mut().button_padding.x = 10.0;
                                    self.game_actions(ui, &id, &game, ROW_HEIGHT);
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
        let cover = Rect::from_min_size(rect.min, vec2(size.x, size.x * 1.5));
        self.paint_cover(ui, cover, game);
        if !game.installed {
            ui.painter()
                .rect_filled(cover, self.theme.rounding, Color32::from_black_alpha(150));
        }
        let stroke = if response.hovered() || response.has_focus() {
            Stroke::new(2.0, self.theme.accent)
        } else {
            Stroke::new(1.0, self.theme.border())
        };
        ui.painter()
            .rect_stroke(cover, self.theme.rounding, stroke, StrokeKind::Inside);
        if self.theme.noel {
            noel::snow_cap(ui.painter(), cover);
        }
        let center = (cover.bottom() + rect.bottom()) / 2.0;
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
        self.section(ui, "THÈME");
        ui.add_space(4.0);
        self.theme_cards(ui);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Recharger").clicked() {
                self.load_theme(ui.ctx());
            }
            if ui.button("Ouvrir le dossier des thèmes").clicked() {
                self.report(library::open_folder(&self.themes_dir()));
            }
        });

        self.section(ui, "BIBLIOTHÈQUE");
        if ui.button("Choisir les plateformes et les jeux").clicked() {
            self.page = Page::Setup;
        }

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
                        let hint = "Aucun fichier n'est supprimé.";
                        if ui.button("Retirer").on_hover_text(hint).clicked() {
                            removed = Some(i);
                        }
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
            } else if ui.button("⟲  Rechercher à nouveau").clicked() {
                self.start_detection(ui.ctx());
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
            if ui.add_enabled(ready, button).clicked() {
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
    }

    fn window_open(&self) -> bool {
        self.editing.is_some()
            || self.renaming.is_some()
            || self.tidying.is_some()
            || self.dropping.is_some()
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
                // Des réglages non enregistrés seraient perdus.
                Page::Settings if self.draft == self.library.emulators => {}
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

fn duration(minutes: u64) -> String {
    match minutes {
        0..60 => format!("{minutes} min"),
        _ => format!("{} h", minutes / 60),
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
        self.finish_scan();
        self.finish_images();
        self.finish_detection();
        self.finish_moving(ctx);
        self.follow_games(ctx);
        // Fermer maintenant laisserait la bibliothèque sur les anciens chemins.
        if self.moving.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            let text = "Réorganisation des jeux en cours : ferme Gamarium quand elle est finie.";
            if !self.messages.iter().any(|m| m == text) {
                self.messages.push(text.into());
            }
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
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
        if self.unsaved > 0 {
            self.save();
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.shortcuts(ui.ctx());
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
        egui::CentralPanel::no_frame()
            .frame(Frame::new().inner_margin(margin))
            .show(ui, |ui| match &page {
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
                Page::Settings => {
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .show(ui, |ui| self.settings_page(ui));
                }
            });
        self.edit_window(ui.ctx());
        self.rename_window(ui.ctx());
        self.tidy_window(ui.ctx());
        self.drop_window(ui.ctx());
        self.typing = ui.ctx().text_edit_focused();
        if let Some(id) = self.removing.take() {
            self.remove_game(&id);
        }
    }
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

//! Installe, lance et désinstalle les jeux Epic sans le launcher Epic, avec legendary : un
//! programme séparé (GPL-3.0), téléchargé au premier usage.
//! https://github.com/legendary-gl/legendary

use crate::library::{self, Launch};
use crate::{gog, riot, steam, stores};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const URL: &str =
    "https://github.com/legendary-gl/legendary/releases/download/0.21.1/legendary_windows_x64.exe";
const SHA256: &str = "6be77857dc0a6dd33ea7442ce8b5291944ec6da53757f81ca95b57ce794baf5b";
const EXE: &str = "legendary-0.21.1.exe";
/// Début de `Launch::Uri` pour un jeu que Gamarium lance lui-même.
pub const PREFIX: &str = "legendary:";
/// Le jeu doit être mis à jour avant de se lancer.
pub const OUTDATED: &str = "Mise à jour du jeu nécessaire : Gamarium la télécharge.";
/// Le joueur doit se connecter avant de lancer le jeu.
pub const SIGNED_OUT: &str = "Connexion à Epic nécessaire : connecte-toi, puis relance le jeu.";
pub const DISCARDED: &str = "Fichiers du téléchargement effacés.";
pub const NOT_OURS: &str =
    "Aucun fichier effacé : Gamarium n'efface que les dossiers qu'il a créés.";
/// Débits gardés pour les courbes, un par seconde : une minute, plus celui qui sort du cadre.
pub const HISTORY: usize = 62;
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Connexion Epic, jeux installés et programme. Pas dans les données de Gamarium : la connexion
/// ne doit jamais se trouver dans un dossier que le joueur pourrait partager.
fn dir() -> Option<PathBuf> {
    std::env::var_os("LEGENDARY_CONFIG_PATH")
        .map(PathBuf::from)
        .or_else(|| Some(Path::new(&std::env::var_os("LOCALAPPDATA")?).join("Gamarium\\legendary")))
}

fn json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Jeux installés par legendary, sans les extensions.
pub fn installed() -> Vec<Value> {
    let games = dir().and_then(|dir| json(&dir.join("installed.json")));
    let games = games.as_ref().and_then(Value::as_object);
    let games = games.into_iter().flat_map(|g| g.values());
    games.filter(|g| g["is_dlc"] != true).cloned().collect()
}

fn find(app: &str) -> Option<Value> {
    installed().into_iter().find(|g| g["app_name"] == app)
}

/// Fiches des jeux possédés, au même format que le catalogue du launcher Epic.
pub fn catalog() -> Vec<Value> {
    let files = dir().and_then(|dir| fs::read_dir(dir.join("metadata")).ok());
    let files = files.into_iter().flatten().flatten();
    let entry = |path: PathBuf| Some(json(&path)?["metadata"].take());
    files.filter_map(|f| entry(f.path())).collect()
}

/// Demande à Epic la liste des jeux possédés, si le joueur s'est déjà connecté.
pub fn refresh() {
    if dir().is_some_and(|dir| dir.join("user.json").is_file()) {
        let _ = run(&["list"], &Stop::default(), |_| {});
    }
}

/// Notes `<jeu>.txt`, avec le dossier créé par Gamarium pour une installation pas finie.
fn partial_dir() -> Option<PathBuf> {
    Some(dir()?.join("partiels"))
}

/// Notes d'une autre plateforme, rangées comme celles d'Epic.
pub fn notes(store: &str) -> Option<PathBuf> {
    Some(partial_dir()?.join(store))
}

/// Dossiers des installations arrêtées avant la fin, par jeu (même « id » que `Job::start`).
pub fn partials() -> HashMap<String, PathBuf> {
    let read = |store: &'static str, notes: Option<PathBuf>| {
        let notes = notes.and_then(|dir| fs::read_dir(dir).ok());
        let notes = notes.into_iter().flatten().flatten();
        notes.filter_map(move |note| {
            let note = note.path();
            let dir = PathBuf::from(fs::read_to_string(&note).ok()?);
            let app = note.file_stem()?.to_str()?;
            dir.is_dir().then(|| (format!("{store}:{app}"), dir))
        })
    };
    let epic = read("epic", partial_dir());
    let others = ["riot", "gog"];
    let others = others.into_iter().flat_map(|s| read(s, notes(s)));
    epic.chain(others).chain(steam::partials()).collect()
}

/// Note le dossier que legendary va créer. Un dossier déjà là n'est pas noté : il peut contenir
/// autre chose, donc Gamarium ne l'effacera jamais.
pub fn note_partial(notes: &Path, app: &str, base: &Path, folder: &str) -> io::Result<()> {
    let mut parts = Path::new(folder).components();
    let single = matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    );
    let dir = base.join(folder);
    if !single || dir.exists() {
        return Ok(());
    }
    let dir = dir.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
    fs::create_dir_all(notes)?;
    fs::write(notes.join(format!("{app}.txt")), dir)
}

/// Dossier du jeu, nommé comme dans legendary (`prepare_download`).
fn folder_name(app: &str) -> Option<String> {
    let meta = json(&dir()?.join("metadata").join(format!("{app}.json")))?;
    let name = meta["metadata"]["customAttributes"]["FolderName"]["value"].as_str();
    Some(name.unwrap_or(app).into())
}

fn forget_partial(app: &str) {
    if let Some(notes) = partial_dir() {
        let _ = fs::remove_file(notes.join(format!("{app}.txt")));
    }
}

/// Le téléchargement tout juste arrêté peut garder un fichier ouvert un instant.
pub fn delete_dir(dir: &Path) -> io::Result<()> {
    for _ in 0..10 {
        if fs::remove_dir_all(dir).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(300));
    }
    fs::remove_dir_all(dir)
}

/// Dossier proposé pour installer. Pas « Program Files\Epic Games » : Windows y refuse
/// l'écriture sans droits administrateur, que Gamarium n'a pas.
pub fn default_dir() -> PathBuf {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    PathBuf::from(drive + "\\Epic Games")
}

/// Crée le dossier et vérifie qu'on peut y ajouter celui d'un jeu, avant tout téléchargement.
pub fn check_writable(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let probe = dir.join(format!("gamarium-{}", library::now()));
    fs::create_dir(&probe)?;
    fs::remove_dir(probe)
}

/// Arrête le travail en cours à la demande du joueur.
#[derive(Default)]
pub struct Stop {
    /// Processus de legendary, 0 sans lui.
    pid: AtomicU32,
    asked: AtomicBool,
}

impl Stop {
    pub fn refuse(&self) {
        self.asked.store(false, Ordering::SeqCst);
    }

    pub fn asked(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }
}

pub struct Output {
    pub ok: bool,
    pub text: String,
}

impl Output {
    pub fn has(&self, texts: &[&str]) -> bool {
        texts.iter().any(|t| self.text.contains(t))
    }

    fn signed_out(&self) -> bool {
        self.has(&["No saved credentials", "credentials are no longer valid"])
    }

    fn offline(&self) -> bool {
        self.has(&["ConnectionError", "HTTP request for login failed"])
    }

    /// Mémoire à autoriser, en Mio, quand un gros jeu dépasse la limite de legendary (2 Gio).
    fn memory_needed(&self) -> Option<&str> {
        let (_, rest) = self.text.split_once("--max-shared-memory ")?;
        let size = rest.split_once('"')?.0;
        size.parse::<u32>().is_ok().then_some(size)
    }

    /// Ce qui a bloqué, en français pour les cas courants.
    fn problem(&self) -> String {
        if self.has(&["via a third-party store", "requires installation via Uplay"]) {
            return "Ce jeu passe par un autre launcher (EA ou Ubisoft) : installe-le avec Epic."
                .into();
        }
        if let Some((_, sizes)) = self.text.split_once("Not enough available disk space!") {
            let sizes = sizes.lines().next().unwrap_or_default().trim();
            let (free, needed) = sizes.split_once(" < ").unwrap_or((sizes, "?"));
            let [free, needed] = [free, needed].map(|s| s.replace("GiB", "Go"));
            return format!("Pas assez de place sur le disque : {free} libres, {needed} demandés.");
        }
        if self.offline() {
            return "Epic ne répond pas : vérifie ta connexion Internet.".into();
        }
        if self.signed_out() {
            return SIGNED_OUT.into();
        }
        let mut lines = self.text.lines().rev().filter(|l| !l.contains("[PYI-"));
        let error = |l: &&str| {
            let marks = ["ERROR", "CRITICAL", "WARNING", "Failure:", "Error:"];
            marks.iter().any(|m| l.contains(m))
        };
        let line = lines.find(error).unwrap_or("aucun détail");
        format!("Epic : {}", line.trim())
    }
}

/// Télécharge ce programme au premier usage. Un fichier différent de celui attendu n'est pas gardé.
pub fn fetch(name: &str, url: &str, sha256: &str, exe: &Path) -> Result<(), String> {
    static DOWNLOAD: Mutex<()> = Mutex::new(());
    let _guard = DOWNLOAD.lock();
    if exe.is_file() {
        return Ok(());
    }
    let error = |e: io::Error| format!("Téléchargement de {name} : {e}");
    let fresh = exe.with_extension("part");
    stores::download(url, &fresh).map_err(error)?;
    let hash = Command::new("certutil.exe")
        .arg("-hashfile")
        .arg(&fresh)
        .arg("SHA256")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(error)?;
    if !String::from_utf8_lossy(&hash.stdout).contains(sha256) {
        let _ = fs::remove_file(&fresh);
        return Err(format!(
            "Téléchargement de {name} : le fichier reçu n'est pas le bon."
        ));
    }
    fs::rename(&fresh, exe).map_err(error)
}

fn run(args: &[&str], stop: &Stop, line: impl FnMut(&str)) -> Result<Output, String> {
    let dir = dir().ok_or("variable LOCALAPPDATA absente")?;
    let exe = dir.join(EXE);
    fetch("legendary", URL, SHA256, &exe)?;
    exec(&exe, args, ("LEGENDARY_CONFIG_PATH", &dir), stop, line)
}

/// Lance legendary ou gogdl et lit ce qu'il écrit. `config` : la variable qui donne son dossier.
pub fn exec(
    exe: &Path,
    args: &[&str],
    config: (&str, &Path),
    stop: &Stop,
    mut line: impl FnMut(&str),
) -> Result<Output, String> {
    let name = exe.file_stem().unwrap_or_default().display();
    let error = |e: io::Error| format!("{name} : {e}");
    let (reader, writer) = io::pipe().map_err(error)?;
    // La commande est détruite ici : elle garderait le tube ouvert.
    let mut child = Command::new(exe)
        .args(args)
        .env(config.0, config.1)
        .stdin(Stdio::null())
        .stdout(writer.try_clone().map_err(error)?)
        .stderr(writer)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(error)?;
    stop.pid.store(child.id(), Ordering::SeqCst);
    if stop.asked.load(Ordering::SeqCst) {
        kill(child.id());
    }
    let (sender, lines) = channel();
    thread::spawn(move || {
        for line in BufReader::new(reader).split(b'\n').map_while(Result::ok) {
            if sender
                .send(String::from_utf8_lossy(&line).trim_end().to_owned())
                .is_err()
            {
                return;
            }
        }
    });
    let mut text = String::new();
    loop {
        match lines.recv_timeout(Duration::from_millis(300)) {
            Ok(l) => {
                line(&l);
                text.push_str(&l);
                text.push('\n');
            }
            // Le jeu lancé peut garder le tube ouvert : la fin de legendary suffit.
            Err(RecvTimeoutError::Timeout) if !matches!(child.try_wait(), Ok(None)) => break,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let ok = child.wait().map_err(error)?.success();
    stop.pid.store(0, Ordering::SeqCst);
    Ok(Output { ok, text })
}

/// Avec ses processus de téléchargement. Relancé, il reprend où il en était.
fn kill(pid: u32) {
    let _ = Command::new("taskkill.exe")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
}

/// Code de connexion dans le texte de la page d'Epic : `{…,"authorizationCode":"…",…}`.
fn page_code(page: &str) -> Option<&str> {
    let (_, rest) = page.split_once("\"authorizationCode\"")?;
    let rest = rest.trim_start_matches([':', ' ']).strip_prefix('"')?;
    let code = rest.split_once('"')?.0;
    let safe = !code.is_empty() && code.bytes().all(|b| b.is_ascii_alphanumeric());
    safe.then_some(code)
}

fn copied_code() -> Option<String> {
    let text = arboard::Clipboard::new().ok()?.get_text().ok()?;
    page_code(&text).map(String::from)
}

/// Ouvre la page de connexion d'Epic dans le navigateur, sauf si la connexion gardée est encore
/// bonne. La fenêtre intégrée de legendary 0.21.1 ne marche pas sous Windows : la page finit
/// sur un code, que le joueur copie et que Gamarium prend dans le presse-papiers.
fn login(stop: &Stop, send: &impl Fn(Step)) -> Result<(), String> {
    let state = || send(Step::State("Connexion à Epic…".into()));
    state();
    // Un code d'une connexion précédente ne sert plus.
    let mut last = copied_code();
    let output = run(&["auth", "--disable-webview"], stop, |_| {})?;
    if output.has(&["credentials are still valid"]) {
        return Ok(());
    }
    if output.offline() || !output.has(&["Please login via"]) {
        return Err(output.problem());
    }
    let mut expired = false;
    loop {
        send(Step::Login { expired });
        let code = loop {
            if stop.asked.load(Ordering::SeqCst) {
                return Err("Connexion à Epic annulée.".into());
            }
            match copied_code() {
                Some(code) if last.as_ref() != Some(&code) => break code,
                _ => thread::sleep(Duration::from_millis(300)),
            }
        };
        state();
        let output = run(&["auth", "--code", &code], stop, |_| {})?;
        if output.has(&["Successfully logged in"]) {
            run(&["list"], stop, |_| {})?;
            return Ok(());
        }
        if !output.has(&["authorization_code_not_found"]) {
            return Err(output.problem());
        }
        expired = true;
        last = Some(code);
    }
}

/// Lance le jeu, sans attendre sa fin.
pub fn launch(app: &str) -> Result<(), String> {
    let stop = Stop::default();
    get_saves(app)?;
    let mut output = run(&["launch", app], &stop, |_| {})?;
    if !output.ok && output.offline() {
        output = run(&["launch", app, "--offline"], &stop, |_| {})?;
    }
    match output.ok {
        true => Ok(()),
        false if output.has(&["Game is out of date"]) => Err(OUTDATED.into()),
        false => Err(output.problem()),
    }
}

fn has_cloud_saves(app: &str) -> bool {
    let meta = dir().and_then(|dir| json(&dir.join("metadata").join(format!("{app}.json"))));
    meta.is_some_and(|m| m["metadata"]["customAttributes"]["CloudSaveFolder"].is_object())
}

/// Envoie les sauvegardes de ce PC si elles sont plus récentes que celles d'Epic.
/// Rend vrai si celles d'Epic sont plus récentes.
pub fn send_saves(app: &str) -> bool {
    let args = ["-y", "sync-saves", "--skip-download", "--accept-path", app];
    has_cloud_saves(app)
        && run(&args, &Stop::default(), |_| {}).is_ok_and(|o| o.has(&["Cloud save for"]))
}

/// legendary vide le dossier de sauvegarde avant d'y mettre celles d'Epic : on en garde une copie.
fn get_saves(app: &str) -> Result<(), String> {
    if !send_saves(app) {
        return Ok(());
    }
    let error = |e: io::Error| format!("Jeu non lancé, copie des sauvegardes impossible : {e}");
    let saves = find(app).and_then(|g| g["save_path"].as_str().map(PathBuf::from));
    let (Some(saves), Some(dir)) = (saves, dir()) else {
        return Ok(());
    };
    if saves.is_dir() {
        let copy = dir.join("sauvegardes").join(app);
        copy_dir(&saves, &copy.join(library::now().to_string())).map_err(error)?;
    }
    let args = ["-y", "sync-saves", "--skip-upload", "--accept-path", app];
    let output = run(&args, &Stop::default(), |_| {})?;
    match output.ok {
        true => Ok(()),
        false => Err(format!("Sauvegardes d'Epic : {}", output.problem())),
    }
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

#[derive(Clone)]
pub enum Task {
    Login,
    /// Dans un sous-dossier du dossier donné. Pour Steam : dans cette bibliothèque.
    Install(PathBuf),
    Update,
    /// Reprend un jeu installé par le launcher Epic dans ce dossier.
    Import(PathBuf),
    /// Rend au launcher Epic un jeu qu'il avait installé.
    Release,
    /// Avec le dossier du jeu.
    Uninstall(PathBuf),
    /// Efface les fichiers d'une installation arrêtée avant la fin.
    Discard,
}

pub enum Step {
    State(String),
    /// L'arrêt demandé est impossible : le téléchargement continue.
    Refused(String),
    Progress(Progress),
    /// Le joueur doit copier la page d'Epic. `expired` : le code copié ne marche plus.
    Login {
        expired: bool,
    },
    /// Avec un message à montrer.
    Done(Option<String>),
}

/// Travail en cours sur un jeu, Epic, Steam, Riot ou GOG. Un seul à la fois : legendary n'en accepte
/// pas deux.
pub struct Job {
    pub id: String,
    pub task: Task,
    /// Étape en cours, vide pendant le téléchargement.
    pub state: String,
    pub progress: Option<Progress>,
    /// Arrêté pour être repris plus tard.
    pub paused: bool,
    /// Arrêté pour effacer ses fichiers.
    pub discard: bool,
    /// Connexion attendue dans le navigateur, avec `expired`.
    pub login: Option<bool>,
    pub steps: Receiver<Step>,
    /// Une désinstallation arrêtée laisserait un jeu à moitié effacé.
    pub can_stop: bool,
    stop: Arc<Stop>,
}

impl Job {
    /// `id` : « epic:<nom Epic du jeu> », « steam:<numéro> », « riot:<produit>.<version> » ou
    /// « gog:<numéro> ».
    /// `before` : téléchargement en pause que cette tâche reprend.
    pub fn start(
        id: &str,
        task: Task,
        before: Option<Progress>,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let (sender, steps) = channel();
        let stop = Arc::new(Stop::default());
        let job = Self {
            id: id.into(),
            task: task.clone(),
            state: "Préparation…".into(),
            progress: before.clone(),
            paused: false,
            discard: false,
            login: None,
            steps,
            can_stop: !matches!(task, Task::Uninstall(_) | Task::Discard),
            stop: stop.clone(),
        };
        let id = id.to_owned();
        thread::spawn(move || {
            let send = |step: Step| {
                let _ = sender.send(step);
                wake();
            };
            let before = before.unwrap_or_default();
            let result = match (id.split_once(':').unwrap_or(("", &id)), &task) {
                (("steam", app), Task::Install(dir)) => {
                    steam::install(app, dir, before, &stop, &send).map(|()| None)
                }
                (("riot", app), Task::Install(dir)) => {
                    riot::install(app, dir, before, &stop, &send).map(|()| None)
                }
                (("steam", app), Task::Discard) => steam::discard(app).map(Some),
                (("riot", app), Task::Discard) => riot::discard(app).map(Some),
                (("gog", app), task) => gog::work(app, task, before, &stop, &send),
                ((_, app), task) => work(app, task, before, &stop, &send),
            };
            let message = match result {
                _ if stop.asked.load(Ordering::SeqCst) => match task {
                    Task::Install(_) | Task::Update => {
                        Some("Téléchargement arrêté. Relance-le pour reprendre où il en était.")
                    }
                    _ => None,
                }
                .map(String::from),
                Ok(message) => message,
                Err(e) => Some(e),
            };
            send(Step::Done(message));
        });
        job
    }

    pub fn is_download(&self) -> bool {
        matches!(self.task, Task::Install(_) | Task::Update)
    }

    pub fn verb(&self) -> &'static str {
        match self.task {
            Task::Update => "Mise à jour",
            _ => "Installation",
        }
    }

    pub fn stop(&self) {
        self.stop.asked.store(true, Ordering::SeqCst);
        let pid = self.stop.pid.load(Ordering::SeqCst);
        if pid != 0 {
            kill(pid);
        }
    }
}

fn work(
    app: &str,
    task: &Task,
    mut progress: Progress,
    stop: &Stop,
    send: &impl Fn(Step),
) -> Result<Option<String>, String> {
    let state = |state: String| send(Step::State(state));
    let mut download = |args: &[&str]| {
        state("Préparation…".into());
        let mut run = |args: &[&str]| {
            run(args, stop, |line| {
                if progress.read(line) {
                    send(Step::Progress(progress.clone()));
                }
            })
        };
        let mut output = run(args)?;
        if let Some(size) = output.memory_needed() {
            output = run(&[args, &["--max-shared-memory", size]].concat())?;
        }
        let done = ["Finished installation process", "already up to date"];
        match output.ok && output.has(&done) {
            true => Ok(()),
            false => Err(output.problem()),
        }
    };
    let import = |dir: &Path| {
        login(stop, send)?;
        state("Vérification…".into());
        let dir = dir.to_string_lossy();
        let output = run(
            &["-y", "import", "--disable-check", app, &dir],
            stop,
            |_| {},
        )?;
        match find(app) {
            Some(_) => Ok(()),
            None => Err(output.problem()),
        }
    };
    match task {
        Task::Login => {
            login(stop, send)?;
            return Ok(Some("Compte Epic connecté.".into()));
        }
        Task::Install(base) => {
            login(stop, send)?;
            if let (Some(notes), Some(folder)) = (partial_dir(), folder_name(app)) {
                note_partial(&notes, app, base, &folder)
                    .map_err(|e| format!("Installation impossible à préparer : {e}"))?;
            }
            let base = base.to_string_lossy();
            download(&["-y", "install", app, "--base-path", &base, "--skip-sdl"])?;
            let game = find(app).ok_or("Epic : le jeu n'est pas installé.")?;
            forget_partial(app);
            prerequisites(&game)?;
        }
        Task::Discard => {
            let Some(partial) = partials().remove(&format!("epic:{app}")) else {
                return Ok(Some(NOT_OURS.into()));
            };
            state("Suppression…".into());
            delete_dir(&partial).map_err(|e| {
                format!("Fichiers pas tous effacés dans {} : {e}", partial.display())
            })?;
            forget_partial(app);
            if let Some(dir) = dir() {
                let _ = fs::remove_file(dir.join("tmp").join(format!("{app}.resume")));
            }
            return Ok(Some(DISCARDED.into()));
        }
        Task::Update => {
            download(&["-y", "install", app, "--repair-and-update", "--skip-sdl"])?;
        }
        Task::Import(dir) => import(dir)?,
        Task::Release => {
            let args = ["-y", "uninstall", "--keep-files", "--skip-uninstaller", app];
            let output = run(&args, stop, |_| {})?;
            if find(app).is_some() {
                return Err(output.problem());
            }
        }
        Task::Uninstall(dir) => {
            if find(app).is_none() {
                import(dir)?;
            }
            state("Désinstallation…".into());
            let output = run(&["-y", "uninstall", app], stop, |_| {})?;
            if find(app).is_some() || output.has(&["Deleting failed", "Removing game failed"]) {
                return Err(output.problem());
            }
            stores::forget_epic(app);
            if dir.is_dir() {
                let dir = dir.display();
                return Ok(Some(format!(
                    "Jeu désinstallé. Il reste des fichiers qui ne viennent pas d'Epic dans {dir}"
                )));
            }
        }
    }
    Ok(None)
}

/// Composants livrés avec le jeu (Visual C++, anti-triche…). Windows demande l'autorisation.
fn prerequisites(game: &Value) -> Result<(), String> {
    let info = &game["prereq_info"];
    let (Some(dir), Some(path)) = (game["install_path"].as_str(), info["path"].as_str()) else {
        return Ok(());
    };
    let path = Path::new(dir).join(path.trim_start_matches('/').replace('/', "\\"));
    if !path.is_file() {
        return Ok(());
    }
    library::launch(&Launch::Exe {
        dir: path.parent().unwrap_or(&path).into(),
        args: info["args"].as_str().unwrap_or_default().into(),
        path,
    })
}

/// Avancement d'un téléchargement, tailles en Mio.
#[derive(Clone, Default)]
pub struct Progress {
    pub total: f64,
    pub done: f64,
    /// Déjà là avant une reprise : legendary ne compte que le reste.
    skipped: f64,
    pub left: Option<String>,
    /// Téléchargement, lecture et écriture, en Mio par seconde.
    pub speeds: [Vec<f32>; 3],
    /// Nombre de relevés reçus.
    pub count: u32,
}

impl Progress {
    pub fn share(&self) -> f32 {
        match self.total > 0.0 {
            true => (self.done / self.total) as f32,
            false => 0.0,
        }
    }

    /// Lit une ligne de legendary. Vrai à la dernière de chaque relevé.
    pub fn read(&mut self, line: &str) -> bool {
        let number = |before: &str| -> Option<f64> {
            let rest = line.split_once(before)?.1;
            rest.split_whitespace().next()?.parse().ok()
        };
        if let Some(size) = number("Download size: ") {
            self.total = self.total.max(size);
            self.skipped = self.total - size;
            self.done = self.skipped;
        } else if line.contains("= Progress: ") {
            self.left = time_left(line);
        } else if let Some(done) = number(" - Downloaded: ") {
            self.done = (self.skipped + done).min(self.total);
        } else if let Some(speed) = number(" + Download\t- ") {
            self.push(0, speed);
        } else if let Some(write) = number(" + Disk\t- ") {
            self.push(1, number("(write) / ").unwrap_or(0.0));
            self.push(2, write);
            self.count += 1;
            return true;
        }
        false
    }

    /// Un relevé : débits de téléchargement, lecture et écriture, en Mio par seconde.
    pub fn tick(&mut self, speeds: [f64; 3]) {
        for (i, speed) in speeds.into_iter().enumerate() {
            self.push(i, speed);
        }
        self.count += 1;
    }

    fn push(&mut self, i: usize, speed: f64) {
        let speeds = &mut self.speeds[i];
        if speeds.len() == HISTORY {
            speeds.remove(0);
        }
        speeds.push(speed as f32);
    }
}

/// « … = Progress: 12.34% (…), Running for 00:01:00, ETA: 00:07:05 »
fn time_left(line: &str) -> Option<String> {
    let eta = line.split_once("ETA: ")?.1.trim();
    let mut left = eta.split(':');
    let hours: u64 = left.next()?.parse().ok()?;
    let minutes: u64 = left.next()?.parse().ok()?;
    // À zéro, rien n'est encore mesuré, ou c'est fini.
    (eta != "00:00:00").then(|| time_text((hours * 60 + minutes) * 60))
}

pub fn time_text(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60) {
        (0, 0) => "moins d'une minute".into(),
        (0, m) => format!("{} min restantes", m + 1),
        (h, m) => format!("{h} h {m:02} restantes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_download_progress() {
        let left = |eta: &str| time_left(&format!("[DLManager] INFO: = Progress: 1%, ETA: {eta}"));
        assert_eq!(left("00:07:05").unwrap(), "8 min restantes");
        assert_eq!(left("02:07:05").unwrap(), "2 h 07 restantes");
        assert_eq!(left("00:00:00"), None);

        let mut progress = Progress::default();
        let mut tick = |size: &str, done: &str| {
            assert!(!progress.read(&format!(
                "[cli] INFO: Download size: {size} MiB (Compression"
            )));
            assert!(!progress.read(&format!("[DLManager] INFO:  - Downloaded: {done} MiB, Wri")));
            assert!(!progress.read("[DLManager] INFO:  + Download\t- 30.50 MiB/s (raw) / 40.00"));
            assert!(
                progress
                    .read("[DLManager] INFO:  + Disk\t- 20.00 MiB/s (write) / 1.50 MiB/s (read)")
            );
            (progress.share(), progress.speeds.clone())
        };
        let (share, speeds) = tick("1000.00", "250.00");
        assert_eq!(share, 0.25);
        assert_eq!(speeds, [vec![30.5], vec![1.5], vec![20.0]]);
        // Reprise : il ne reste que 600 Mio à télécharger sur les 1000.
        assert_eq!(tick("600.00", "300.00").0, 0.7);
    }

    #[test]
    fn explains_problems() {
        let problem = |text: &str| {
            let text = text.to_owned();
            Output { ok: false, text }.problem()
        };
        let disk = " ! Failure: Not enough available disk space! 3.20 GiB < 50.00 GiB\n\n[cli] CRITICAL: Installation cannot proceed, exiting.";
        assert_eq!(
            problem(disk),
            "Pas assez de place sur le disque : 3.20 Go libres, 50.00 Go demandés."
        );
        let crash = "Traceback\nKeyError: 'x'\n[PYI-1:ERROR] Failed to execute script";
        assert_eq!(problem(crash), "Epic : KeyError: 'x'");
        let memory = |text: &str| {
            let text = text.to_owned();
            let output = Output { ok: false, text };
            output.memory_needed().map(String::from)
        };
        let big = "MemoryError: 2048.0 MiB < 3103.0 MiB. Try running legendary with \"--enable-reordering\" to reduce memory usage, or use \"--max-shared-memory 3135\" to increase the limit.";
        assert_eq!(memory(big).unwrap(), "3135");
        let reordered = "legendary with \"--enable-reordering --max-shared-memory 3135\"";
        assert_eq!(memory(reordered).unwrap(), "3135");
        assert_eq!(memory(crash), None);
        assert_eq!(problem("ValueError: No saved credentials"), SIGNED_OUT);
    }

    #[test]
    fn reads_login_code() {
        let page = r#"{"warning":"Do not share","redirectUrl":"https://localhost/launcher/authorized?code=a0b1","authorizationCode":"a0b1","exchangeCode":null}"#;
        assert_eq!(page_code(page), Some("a0b1"));
        let pretty = "{\n  \"authorizationCode\": \"a0b1\",\n  \"sid\": null\n}";
        assert_eq!(page_code(pretty), Some("a0b1"));
        let signed_out = r#"{"authorizationCode":null,"sid":"x"}"#;
        assert_eq!(page_code(signed_out), None);
        assert_eq!(page_code(r#"{"authorizationCode":"--delete"}"#), None);
        assert_eq!(page_code("autre texte"), None);
    }

    /// Télécharge le vrai programme : `cargo test -- --ignored`.
    #[test]
    #[ignore = "réseau"]
    fn downloads_legendary() {
        let output = run(&["--version"], &Stop::default(), |_| {}).unwrap();
        assert!(output.ok && output.has(&["0.21.1"]), "{}", output.text);
    }

    #[test]
    fn checks_install_dir() {
        let dir = library::test_dir("epic_install").join("Epic Games");
        check_writable(&dir).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let file = dir.join("fichier");
        fs::write(&file, "1").unwrap();
        assert!(check_writable(&file).is_err());
    }

    #[test]
    fn notes_only_new_folders() {
        let base = library::test_dir("epic_partial");
        let notes = base.join("partiels");
        let noted = |app: &str| fs::read_to_string(notes.join(format!("{app}.txt"))).ok();
        note_partial(&notes, "a", &base, "Jeu").unwrap();
        assert_eq!(noted("a").unwrap(), base.join("Jeu").to_str().unwrap());
        fs::create_dir_all(base.join("Ancien\\Mods")).unwrap();
        for folder in ["Ancien", "..", "", "x\\..\\..", "C:\\"] {
            note_partial(&notes, "b", &base, folder).unwrap();
            assert_eq!(noted("b"), None, "{folder}");
        }
        delete_dir(&base.join("Ancien")).unwrap();
        assert!(!base.join("Ancien").exists());
    }

    #[test]
    fn copies_saves() {
        let dir = library::test_dir("epic_saves");
        fs::create_dir_all(dir.join("a\\b")).unwrap();
        fs::write(dir.join("a\\b\\save"), "1").unwrap();
        copy_dir(&dir.join("a"), &dir.join("copie")).unwrap();
        assert_eq!(fs::read(dir.join("copie\\b\\save")).unwrap(), b"1");
    }
}

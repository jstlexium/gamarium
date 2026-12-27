//! Installe les jeux GOG sans GOG Galaxy, avec gogdl : le programme séparé (GPL-3.0) de Heroic
//! Games Launcher, téléchargé au premier usage.
//! https://github.com/Heroic-Games-Launcher/heroic-gogdl

use crate::epic::{self, Output, Progress, Step, Stop, Task};
use crate::library::{self, Launch};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

const URL: &str = "https://github.com/Heroic-Games-Launcher/heroic-gogdl/releases/download/v1.4.1/gogdl_windows_x86_64.exe";
const SHA256: &str = "ae91ff7fd5dab8d1231b374cfe6f4c8802cee26a20016f2f34b527df033f1861";
const EXE: &str = "gogdl-1.4.1.exe";
/// Page de connexion de GOG Galaxy, la seule que gogdl accepte. Elle finit sur une adresse qui
/// contient le code.
const LOGIN: &str = "https://auth.gog.com/auth?client_id=46899977096215655&redirect_uri=https%3A%2F%2Fembed.gog.com%2Fon_login_success%3Forigin%3Dclient&response_type=code&layout=galaxy";
const MIB: f64 = 1024.0 * 1024.0;
/// Windows refuse une ligne de commande de plus de 8191 caractères.
const LINE_LIMIT: usize = 7000;

/// Connexion, programme et jeux installés. Pas dans les données de Gamarium : la connexion ne
/// doit jamais se trouver dans un dossier que le joueur pourrait partager.
fn dir() -> Option<PathBuf> {
    std::env::var_os("GOGDL_CONFIG_PATH")
        .map(PathBuf::from)
        .or_else(|| Some(Path::new(&std::env::var_os("LOCALAPPDATA")?).join("Gamarium\\gog")))
}

fn folder() -> Result<PathBuf, String> {
    dir().ok_or("variable LOCALAPPDATA absente".into())
}

/// Un jeu installé par Gamarium.
#[derive(Serialize, Deserialize)]
pub struct Installed {
    pub dir: PathBuf,
    /// Ses composants (Visual C++, registre…) sont installés aussi.
    ready: bool,
}

/// La liste gardée, avec les jeux d'un disque débranché.
fn recorded(home: &Path) -> io::Result<BTreeMap<String, Installed>> {
    match fs::read(home.join("installes.json")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        text => Ok(serde_json::from_slice(&text?)?),
    }
}

/// Jeux installés par Gamarium, par numéro GOG.
pub fn installed() -> BTreeMap<String, Installed> {
    let games = dir().and_then(|dir| recorded(&dir).ok());
    let mut games = games.unwrap_or_default();
    games.retain(|_, game| game.dir.is_dir());
    games
}

/// `game` absent : le jeu est oublié.
fn record(home: &Path, id: &str, game: Option<Installed>) -> Result<(), String> {
    let save = || {
        let mut games = recorded(home)?;
        match game {
            Some(game) => games.insert(id.into(), game),
            None => games.remove(id),
        };
        let file = home.join("installes.json");
        fs::write(file.with_extension("tmp"), serde_json::to_vec(&games)?)?;
        fs::rename(file.with_extension("tmp"), file)
    };
    save().map_err(|e| format!("Liste des jeux GOG : {e}"))
}

/// Dossier proposé pour installer, celui des installateurs de GOG.
pub fn default_dir() -> PathBuf {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    PathBuf::from(drive + "\\GOG Games")
}

fn json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Fiches des jeux possédés, avec leur numéro.
pub fn catalog() -> Vec<(String, Value)> {
    let Some(dir) = dir() else {
        return Vec::new();
    };
    let owned = json(&dir.join("possedes.json")).unwrap_or_default();
    let ids = owned.as_array().into_iter().flatten();
    ids.filter_map(|id| {
        let id = id.as_str()?;
        Some((id.into(), json(&card(&dir, id))?))
    })
    .collect()
}

fn card(dir: &Path, id: &str) -> PathBuf {
    dir.join("fiches").join(format!("{id}.json"))
}

fn run(args: &[&str], stop: &Stop, line: impl FnMut(&str)) -> Result<Output, String> {
    let dir = folder()?;
    let exe = dir.join(EXE);
    epic::fetch("gogdl", URL, SHA256, &exe)?;
    let auth = dir.join("auth.json");
    let auth = auth.to_string_lossy();
    let args = [&["--auth-config-path", &auth], args].concat();
    epic::exec(&exe, &args, ("GOGDL_CONFIG_PATH", &dir), stop, line)
}

/// Ce qui a bloqué, en français pour les cas courants.
fn problem(output: &Output) -> String {
    let text = if output.has(&["Not enough disk space"]) {
        "pas assez de place sur le disque."
    } else if output.has(&[
        "ConnectionError",
        "Failed to reach GOG",
        "Failed to refresh",
    ]) {
        "pas de réponse, vérifie ta connexion Internet."
    } else if output.has(&["No builds found", "content system api"]) {
        "ce jeu ne se télécharge que depuis le site de GOG."
    } else {
        let mut lines = output.text.lines().rev();
        let error = lines.find(|l| l.contains("Error") || l.contains("ERROR"));
        // Sans droit sur le jeu, gogdl insiste une minute, puis s'arrête sans rien dire.
        let silent = "téléchargement refusé, vérifie que le jeu est bien sur ton compte.";
        error.unwrap_or(silent).trim()
    };
    format!("GOG : {text}")
}

/// Réponse de gogdl, au milieu de son journal.
fn answer(output: &Output) -> Option<Value> {
    let mut lines = output.text.lines().rev();
    lines.find_map(|l| serde_json::from_str(l).ok().filter(Value::is_object))
}

/// Connexion gardée, renouvelée par gogdl si besoin.
fn credentials(stop: &Stop) -> Result<Option<Value>, String> {
    if !folder()?.join("auth.json").is_file() {
        return Ok(None);
    }
    let output = run(&["auth"], stop, |_| {})?;
    if output.has(&["Failed to refresh"]) {
        return Err(problem(&output));
    }
    Ok(answer(&output).filter(|a| a["access_token"].is_string()))
}

/// Code dans l'adresse de la page où finit la connexion.
fn page_code(address: &str) -> Option<&str> {
    let (_, query) = address.trim().split_once("/on_login_success?")?;
    let code = query.split('&').find_map(|p| p.strip_prefix("code="))?;
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
    (!code.is_empty() && !code.starts_with('-') && code.bytes().all(safe)).then_some(code)
}

fn copied_code() -> Option<String> {
    let text = arboard::Clipboard::new().ok()?.get_text().ok()?;
    page_code(&text).map(String::from)
}

/// Ouvre la page de connexion dans le navigateur, sauf si la connexion gardée est encore bonne.
fn login(stop: &Stop, send: &impl Fn(Step)) -> Result<(), String> {
    let state = || send(Step::State("Connexion à GOG…".into()));
    state();
    // Un code d'une connexion précédente ne sert plus.
    let mut last = copied_code();
    if credentials(stop)?.is_some() {
        return Ok(());
    }
    library::launch(&Launch::Uri(LOGIN.into()))?;
    let mut expired = false;
    loop {
        send(Step::Login { expired });
        let code = loop {
            if stop.asked() {
                return Err("Connexion à GOG annulée.".into());
            }
            match copied_code() {
                Some(code) if last.as_ref() != Some(&code) => break code,
                _ => thread::sleep(Duration::from_millis(300)),
            }
        };
        state();
        let output = run(&["auth", "--code", &code], stop, |_| {})?;
        if answer(&output).is_some_and(|a| a["access_token"].is_string()) {
            return Ok(());
        }
        if output.has(&["Failed to reach GOG"]) {
            return Err(problem(&output));
        }
        expired = true;
        last = Some(code);
    }
}

/// Demande à GOG la liste des jeux possédés, si le joueur s'est déjà connecté.
pub fn refresh() {
    if dir().is_some_and(|dir| dir.join("auth.json").is_file()) {
        let _ = list(&Stop::default());
    }
}

/// curl livré avec Windows. Les réglages passent par l'entrée : une ligne de commande est visible
/// de tous, et la connexion s'y trouve.
fn curl(config: &str) -> io::Result<Vec<u8>> {
    let mut child = Command::new("curl.exe")
        .args(["--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(epic::CREATE_NO_WINDOW)
        .spawn()?;
    if let Some(mut input) = child.stdin.take() {
        input.write_all(b"silent\nfail\nlocation\nmax-time = 60\n")?;
        input.write_all(config.as_bytes())?;
    }
    Ok(child.wait_with_output()?.stdout)
}

/// Texte sans danger entre guillemets dans les réglages de curl.
fn plain(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_graphic() && !b"\"\\".contains(&b))
}

fn list(stop: &Stop) -> Result<(), String> {
    let error = |e: io::Error| format!("Liste des jeux GOG : {e}");
    let dir = folder()?;
    let Some(account) = credentials(stop)? else {
        return Err("Connexion à GOG nécessaire.".into());
    };
    let field = |key: &str| account[key].as_str().filter(|v| plain(v));
    let (Some(token), Some(user)) = (field("access_token"), field("user_id")) else {
        return Err("Liste des jeux GOG : connexion illisible.".into());
    };
    let mut ids: Vec<String> = Vec::new();
    let mut page = String::new();
    loop {
        let config = format!(
            "url = \"https://galaxy-library.gog.com/users/{user}/releases{page}\"\n\
             header = \"Authorization: Bearer {token}\"\n"
        );
        let answer = curl(&config).map_err(error)?;
        let answer: Value = serde_json::from_slice(&answer)
            .map_err(|_| "Liste des jeux GOG : pas de réponse, réessaie plus tard.")?;
        ids.extend(gog_ids(&answer));
        match answer["next_page_token"].as_str() {
            Some(next) if !next.is_empty() && plain(next) => {
                let next = format!("?page_token={next}");
                if next == page {
                    break;
                }
                page = next;
            }
            _ => break,
        }
    }
    ids.sort();
    ids.dedup();
    cards(&dir, &ids).map_err(error)?;
    let ids = serde_json::to_vec(&ids).map_err(|e| error(e.into()))?;
    fs::write(dir.join("possedes.json"), ids).map_err(error)
}

/// Télécharge les fiches publiques qui manquent : nom, images et systèmes de chaque jeu.
fn cards(dir: &Path, ids: &[String]) -> io::Result<()> {
    fs::create_dir_all(dir.join("fiches"))?;
    let mut config = String::from("parallel\n");
    let missing = ids.iter().filter(|id| json(&card(dir, id)).is_none());
    for id in missing {
        let file = card(dir, id).to_string_lossy().replace('\\', "/");
        config += &format!(
            "url = \"https://gamesdb.gog.com/platforms/gog/external_releases/{id}\"\n\
             output = \"{file}\"\n"
        );
    }
    if config.contains("url") {
        curl(&config)?;
    }
    Ok(())
}

/// Numéros des jeux GOG d'une page : Galaxy y mêle ceux des autres plateformes reliées.
fn gog_ids(page: &Value) -> Vec<String> {
    let items = page["items"].as_array().into_iter().flatten();
    let ids = items.filter(|i| i["platform_id"] == "gog");
    let ids = ids.filter_map(|i| i["external_id"].as_str());
    ids.filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .map(String::from)
        .collect()
}

/// Lit une ligne de gogdl, presque la même que celles de legendary. Il compte ce qu'il écrit,
/// et après une reprise seulement le reste.
fn read(progress: &mut Progress, line: &str) -> bool {
    let sizes = line.split_once("= Progress: ").and_then(|(_, rest)| {
        let (done, total) = rest
            .split(' ')
            .nth(1)?
            .trim_end_matches(',')
            .split_once('/')?;
        Some((done.parse::<f64>().ok()?, total.parse::<f64>().ok()?))
    });
    if let Some((done, total)) = sizes {
        let (done, total) = (done / MIB, total / MIB);
        progress.total = progress.total.max(total);
        progress.done = (progress.total - total + done).min(progress.total);
    }
    progress.read(line)
}

/// Langue du jeu : celle de Windows si le jeu l'a, sinon l'anglais.
fn language(offered: &Value, windows: &str) -> String {
    let short = |l: &str| l.split('-').next().unwrap_or_default().to_lowercase();
    let codes = || offered.as_array().into_iter().flatten();
    let codes = || codes().filter_map(Value::as_str);
    let same = codes().find(|l| l.eq_ignore_ascii_case(windows));
    let found = same.or_else(|| codes().find(|l| short(l) == short(windows)));
    found.unwrap_or("en-US").into()
}

fn windows_language() -> String {
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Control Panel\\International");
    key.and_then(|k| k.get_value("LocaleName"))
        .unwrap_or_default()
}

/// Nom anglais attendu par les installateurs de GOG.
fn language_name(code: &str) -> &'static str {
    match code.split('-').next().unwrap_or_default() {
        "fr" => "French",
        "de" => "German",
        "es" => "Spanish",
        "it" => "Italian",
        "pl" => "Polish",
        "pt" => "Portuguese",
        "ru" => "Russian",
        "ja" => "Japanese",
        "ko" => "Korean",
        "zh" => "Chinese",
        _ => "English",
    }
}

fn manifest(dir: &Path, id: &str) -> PathBuf {
    dir.join("heroic_gogdl\\manifests").join(id)
}

fn note(id: &str) -> Option<PathBuf> {
    Some(epic::notes("gog")?.join(format!("{id}.txt")))
}

pub fn work(
    id: &str,
    task: &Task,
    mut progress: Progress,
    stop: &Stop,
    send: &impl Fn(Step),
) -> Result<Option<String>, String> {
    let state = |state: &str| send(Step::State(state.into()));
    let home = folder()?;
    let support = home.join("support").join(id);
    match task {
        Task::Login => {
            login(stop, send)?;
            list(stop)?;
            Ok(Some("Compte GOG connecté.".into()))
        }
        Task::Install(_) | Task::Update => {
            login(stop, send)?;
            state("Préparation…");
            let output = run(&["info", id, "--platform", "windows"], stop, |_| {})?;
            let info = answer(&output).filter(|_| output.ok);
            let info = info.ok_or_else(|| problem(&output))?;
            let lang = language(&info["languages"], &windows_language());
            let old = installed().remove(id);
            let (command, path, game) = match (task, &old) {
                (Task::Install(base), None) => {
                    let name = info["folder_name"].as_str().unwrap_or_default();
                    prepare(id, base, name)?;
                    // Une fiche d'une installation effacée ferait croire à gogdl que tout est là.
                    let _ = fs::remove_file(manifest(&home, id));
                    ("download", base.clone(), base.join(name))
                }
                (_, Some(old)) => ("update", old.dir.clone(), old.dir.clone()),
                _ => return Err("Ce jeu n'a pas été installé par Gamarium.".into()),
            };
            let (path, support_text) = (path.to_string_lossy(), support.to_string_lossy());
            let args = [
                command,
                id,
                "--platform",
                "windows",
                "--path",
                &path,
                "--support",
                &support_text,
                "--lang",
                &lang,
                "--with-dlcs",
            ];
            let output = run(&args, stop, |line| {
                if read(&mut progress, line) {
                    send(Step::Progress(progress.clone()));
                }
            })?;
            // Écrite seulement quand tout est là.
            if !output.ok || stop.asked() || !manifest(&home, id).is_file() {
                return Err(problem(&output));
            }
            if output.has(&["Nothing to do"]) && old.is_some_and(|old| old.ready) {
                return Ok(Some("Ce jeu est déjà à jour.".into()));
            }
            let mut entry = Installed {
                dir: game.clone(),
                ready: false,
            };
            record(&home, id, Some(entry))?;
            note(id).map(fs::remove_file);
            state("Composants du jeu : Windows peut demander ton accord…");
            if let Err(e) = setup(id, &game, &lang, &info, stop) {
                return Ok(Some(format!(
                    "Jeu installé, mais pas tous ses composants ({e}). S'il ne se lance pas, clique sur « Mettre à jour »."
                )));
            }
            entry = Installed {
                dir: game,
                ready: true,
            };
            record(&home, id, Some(entry))?;
            Ok(None)
        }
        Task::Discard => {
            let Some(partial) = epic::partials().remove(&format!("gog:{id}")) else {
                return Ok(Some(epic::NOT_OURS.into()));
            };
            state("Suppression…");
            erase(&home, id, &partial)?;
            Ok(Some(epic::DISCARDED.into()))
        }
        Task::Uninstall(_) => {
            // Le dossier noté par Gamarium, jamais celui d'un jeu installé autrement.
            let game = installed().remove(id);
            let game = game.ok_or("Ce jeu n'a pas été installé par Gamarium.")?;
            state("Désinstallation : Windows peut demander ton accord…");
            let own = game.dir.join("unins000.exe");
            if own.is_file() {
                let target = format!("/dir={}", game.dir.display());
                elevated(&[command(&own, &["/verysilent", &target])])?;
            }
            erase(&home, id, &game.dir)?;
            record(&home, id, None)?;
            Ok(None)
        }
        Task::Import(_) | Task::Release => Ok(None),
    }
}

/// Note le dossier que gogdl va créer. Un dossier déjà là est refusé : Gamarium l'effacerait
/// avec le jeu, alors qu'il peut contenir autre chose.
fn prepare(id: &str, base: &Path, name: &str) -> Result<(), String> {
    let dir = base.join(name);
    let ours = epic::partials().remove(&format!("gog:{id}"));
    if ours.as_ref() == Some(&dir) {
        return Ok(());
    }
    if !name.is_empty() && dir.exists() {
        let dir = dir.display();
        return Err(format!(
            "{dir} existe déjà. Déplace ce dossier, ou installe le jeu ailleurs."
        ));
    }
    let notes = epic::notes("gog").ok_or("variable LOCALAPPDATA absente")?;
    epic::note_partial(&notes, id, base, name)
        .map_err(|e| format!("Installation impossible à préparer : {e}"))?;
    match note(id).is_some_and(|n| n.is_file()) {
        true => Ok(()),
        false => Err(format!("GOG : dossier « {name} » refusé.")),
    }
}

/// Efface le jeu et ce que gogdl a noté dessus. La note en dernier : sans elle, on ne saurait
/// plus quoi effacer.
fn erase(home: &Path, id: &str, dir: &Path) -> Result<(), String> {
    epic::delete_dir(dir)
        .map_err(|e| format!("Fichiers pas tous effacés dans {} : {e}", dir.display()))?;
    let _ = fs::remove_dir_all(home.join("support").join(id));
    let _ = fs::remove_file(manifest(home, id));
    note(id).map(fs::remove_file);
    Ok(())
}

/// Composants demandés par le jeu, puis ses propres scripts, comme GOG Galaxy.
fn setup(id: &str, dir: &Path, lang: &str, info: &Value, stop: &Stop) -> Result<(), String> {
    let home = folder()?;
    let redist = home.join("composants");
    let manifest = json(&manifest(&home, id)).ok_or("fiche du jeu illisible")?;
    let mut needed = dependencies(&manifest);
    let scripted = manifest["scriptInterpreter"] == true;
    if scripted {
        needed.push("ISI".into());
    }
    if !needed.is_empty() {
        fs::create_dir_all(&redist).map_err(|e| e.to_string())?;
        let path = redist.to_string_lossy();
        let args = ["redist", "--ids", &needed.join(","), "--path", &path];
        let output = run(&args, stop, |_| {})?;
        if !output.ok {
            return Err(problem(&output));
        }
    }
    let support = home.join("support").join(id);
    let mut commands = scripts(&manifest, id, dir, &support, &redist, lang, info);
    let known = json(&redist.join(".gogdl-redist-manifest")).unwrap_or_default();
    commands.extend(components(&known, &needed, &redist));
    elevated(&commands)
}

/// Composants Windows du jeu, dans ses deux formats de fiche.
fn dependencies(manifest: &Value) -> Vec<String> {
    let new = manifest["dependencies"].as_array().into_iter().flatten();
    let old = manifest["product"]["depots"].as_array();
    let old = old.into_iter().flatten().map(|d| &d["redist"]);
    let mut all: Vec<String> = Vec::new();
    for name in new.chain(old).filter_map(Value::as_str) {
        let safe = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
        if !name.starts_with('-') && name.bytes().all(safe) && !all.iter().any(|a| a == name) {
            all.push(name.into());
        }
    }
    all
}

/// Chemin donné par GOG, parfois avec une barre au début : `join` partirait de la racine.
fn inside(dir: &Path, path: &str) -> PathBuf {
    dir.join(path.trim_start_matches(['/', '\\']).replace('/', "\\"))
}

/// Une commande qui attend la fin du programme.
fn command(exe: &Path, args: &[&str]) -> String {
    // Un guillemet venu de GOG sortirait de son argument.
    let safe = |a: &str| a.replace(['"', '\r', '\n'], "");
    let args: String = args.iter().map(|a| format!(" \"{}\"", safe(a))).collect();
    format!("start \"\" /b /wait \"{}\"{args}", exe.display())
}

/// Scripts du jeu et de ses extensions possédées. Mêmes options que Heroic (`setup.ts`), faute
/// de frappe comprise : c'est elle que les installateurs lisent.
fn scripts(
    manifest: &Value,
    id: &str,
    dir: &Path,
    support: &Path,
    redist: &Path,
    lang: &str,
    info: &Value,
) -> Vec<String> {
    let name = language_name(lang);
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let run = |exe: PathBuf, product: &str, name: &str| {
        let args = [
            "/VERYSILENT".into(),
            format!("/DIR={}", dir.display()),
            format!("/Language={name}"),
            format!("/LANG={name}"),
            format!("/ProductId={product}"),
            "/galaxyclient".into(),
            format!("/buildId={}", text(&info["buildId"])),
            format!("/versionName={}", text(&info["versionName"])),
            format!("/lang-code={lang}"),
            format!("/supportDir={}", support.display()),
            "/nodesktopshorctut".into(),
            "/nodesktopshortcut".into(),
        ];
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        exe.is_file().then(|| command(&exe, &args))
    };
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let lower = name.to_lowercase();

    let old = list(&manifest["product"]["support_commands"]);
    let old = old.iter().filter(|c| {
        let languages = list(&c["languages"]);
        let wanted = |l: &Value| [name, lang, "Neutral"].iter().any(|n| l == n);
        languages.iter().any(wanted)
    });
    let old = old.filter_map(|c| {
        let product = text(&c["gameID"]);
        let exe = inside(&inside(support, &product), &text(&c["executable"]));
        run(exe, &product, &lower)
    });

    let owned = list(&manifest["HGLdlcs"]);
    let products = list(&manifest["products"]);
    let new = products.iter().filter_map(|p| {
        let product = p["productId"].as_str()?;
        if product != id && !owned.iter().any(|d| d["id"] == product) {
            return None;
        }
        if manifest["scriptInterpreter"] == true {
            let exe = redist.join("__redist\\ISI\\scriptinterpreter.exe");
            return run(exe, product, name);
        }
        let exe = text(&p["temp_executable"]);
        (!exe.is_empty()).then(|| run(inside(&support.join(product), &exe), product, &lower))?
    });
    old.chain(new).collect()
}

/// Installateurs des composants, avec les options que GOG donne.
fn components(known: &Value, needed: &[String], redist: &Path) -> Vec<String> {
    let depots = known["depots"].as_array();
    let find = |name: &String| {
        let mut depots = depots.into_iter().flatten();
        let program = &depots.find(|d| d["dependencyId"] == *name)?["executable"];
        let path = program["path"].as_str().filter(|p| !p.is_empty())?;
        let exe = inside(redist, path);
        let args = program["arguments"].as_str().unwrap_or_default();
        // L'interpréteur des scripts n'installe rien par lui-même.
        if !exe.is_file() || name == "ISI" {
            return None;
        }
        if !path.to_lowercase().ends_with(".msi") {
            return Some(format!("{} {args}", command(&exe, &[])));
        }
        let quiet = if name == "PHYSXLEGACY" { " /qb" } else { "" };
        Some(format!(
            "start \"\" /b /wait msiexec /i \"{}\" {args}{quiet}",
            exe.display()
        ))
    };
    needed.iter().filter_map(find).collect()
}

/// Lignes de commande qui regroupent ces programmes : Windows ne demande l'accord qu'une fois
/// par ligne.
fn lines(commands: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for command in commands {
        match lines.last_mut() {
            Some(line) if line.len() + command.len() < LINE_LIMIT => {
                line.push_str(" & ");
                line.push_str(command);
            }
            _ => lines.push(command.clone()),
        }
    }
    let line = |l: &String| format!("/d /s /c \"{l}\"");
    lines.iter().map(line).collect()
}

/// Lance ces programmes avec les droits administrateur et attend leur fin.
fn elevated(commands: &[String]) -> Result<(), String> {
    for line in lines(commands) {
        let status = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(
                "Start-Process cmd.exe -ArgumentList $env:GAMARIUM_COMMANDE -Verb RunAs \
                 -WindowStyle Hidden -Wait -ErrorAction Stop",
            )
            .env("GAMARIUM_COMMANDE", line)
            .creation_flags(epic::CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("accord refusé dans Windows".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_login_address() {
        let address = "https://embed.gog.com/on_login_success?origin=client&code=aB3-_x";
        assert_eq!(page_code(address), Some("aB3-_x"));
        for bad in [
            "https://embed.gog.com/on_login_success?origin=client",
            "https://embed.gog.com/on_login_success?code=",
            "https://embed.gog.com/on_login_success?code=--path",
            "https://embed.gog.com/on_login_success?code=a b",
            "code=abc",
        ] {
            assert_eq!(page_code(bad), None, "{bad}");
        }
    }

    #[test]
    fn unplugged_games_stay_recorded() {
        let home = library::test_dir("gog_liste");
        let game = |dir: &str| {
            let dir = home.join(dir);
            Some(Installed { dir, ready: true })
        };
        record(&home, "1", game("absent")).unwrap();
        record(&home, "2", game("")).unwrap();
        assert_eq!(recorded(&home).unwrap().len(), 2);
        record(&home, "2", None).unwrap();
        assert!(recorded(&home).unwrap().contains_key("1"));
        // Une liste illisible n'est pas écrasée.
        fs::write(home.join("installes.json"), "{cassé").unwrap();
        assert!(record(&home, "3", game("")).is_err());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn keeps_only_gog_games() {
        let page = json!({ "items": [
            { "platform_id": "gog", "external_id": "12" },
            { "platform_id": "steam", "external_id": "13" },
            { "platform_id": "gog", "external_id": "../14" },
            { "platform_id": "gog" },
        ] });
        assert_eq!(gog_ids(&page), ["12"]);
        assert!(gog_ids(&Value::Null).is_empty());
    }

    #[test]
    fn reads_progress_after_a_resume() {
        let mut progress = Progress::default();
        let line = |written: u64, total: u64| {
            format!(
                "[PROGRESS] INFO: = Progress: 1.00 {}/{}, Running for: 00:00:05, ETA: 00:07:05",
                written << 20,
                total << 20
            )
        };
        assert!(!read(&mut progress, &line(10, 200)));
        assert_eq!((progress.done, progress.total), (10.0, 200.0));
        assert_eq!(progress.left.as_deref(), Some("8 min restantes"));
        let speeds = [
            "[PROGRESS] INFO:  + Download\t- 5.00 MiB/s (raw) / 8.00 MiB/s (decompressed)",
            "[PROGRESS] INFO:  + Disk\t- 8.00 MiB/s (write) / 2.00 MiB/s (read)",
        ];
        assert!(!read(&mut progress, speeds[0]) && read(&mut progress, speeds[1]));
        assert_eq!(progress.speeds, [vec![5.0], vec![2.0], vec![8.0]]);
        read(&mut progress, &line(0, 150));
        assert_eq!((progress.done, progress.total), (50.0, 200.0));
    }

    #[test]
    fn picks_a_language() {
        let offered = json!(["en-US", "fr-FR", "pt-BR"]);
        assert_eq!(language(&offered, "fr-FR"), "fr-FR");
        assert_eq!(language(&offered, "fr-CA"), "fr-FR");
        assert_eq!(language(&offered, "ja-JP"), "en-US");
        assert_eq!(language(&Value::Null, ""), "en-US");
    }

    #[test]
    fn finds_components() {
        let new = json!({ "dependencies": ["MSVC2017", "MSVC2017", "--path"] });
        assert_eq!(dependencies(&new), ["MSVC2017"]);
        let old = json!({ "product": { "depots": [{ "redist": "DirectX" }, { "size": 1 }] } });
        assert_eq!(dependencies(&old), ["DirectX"]);

        let redist = library::test_dir("gog_redist");
        fs::create_dir_all(redist.join("__redist\\MSVC2017")).unwrap();
        fs::write(redist.join("__redist\\MSVC2017\\vc.exe"), "").unwrap();
        let known = json!({ "depots": [
            { "dependencyId": "MSVC2017", "executable":
                { "path": "__redist/MSVC2017/vc.exe", "arguments": "/q /norestart" } },
            { "dependencyId": "XNA_40", "executable":
                { "path": "__redist/XNA_40/xna.msi", "arguments": "/qn" } },
            { "dependencyId": "DOSBOX", "executable": { "path": "", "arguments": "" } },
        ] });
        fs::create_dir_all(redist.join("__redist\\XNA_40")).unwrap();
        fs::write(redist.join("__redist\\XNA_40\\xna.msi"), "").unwrap();
        let needed = ["MSVC2017", "XNA_40", "DOSBOX", "Absent"].map(String::from);
        let found = components(&known, &needed, &redist);
        assert_eq!(found.len(), 2);
        assert!(found[1].contains(" msiexec /i \"") && found[1].ends_with("xna.msi\" /qn"));
        assert!(found[0].ends_with("\\__redist\\MSVC2017\\vc.exe\" /q /norestart"));
    }

    #[test]
    fn runs_scripts_of_owned_products() {
        let root = library::test_dir("gog_scripts");
        let (support, redist) = (root.join("support"), root.join("composants"));
        let game = Path::new("C:\\GOG Games\\Un jeu");
        let write = |path: PathBuf| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        };
        write(support.join("1\\setup.exe"));
        write(support.join("2\\setup.exe"));
        write(redist.join("__redist\\ISI\\scriptinterpreter.exe"));
        let info = json!({ "buildId": "9", "versionName": "1.0 \"x\" & calc" });
        let of = |m: &Value| scripts(m, "1", game, &support, &redist, "fr-FR", &info);

        let mut new = json!({ "HGLdlcs": [], "products": [
            { "productId": "1", "temp_executable": "/setup.exe" },
            { "productId": "2", "temp_executable": "setup.exe" },
            { "productId": "3", "temp_executable": "" },
        ] });
        let found = of(&new);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("\\support\\1\\setup.exe\" \"/VERYSILENT\""));
        assert!(found[0].contains("\"/DIR=C:\\GOG Games\\Un jeu\" \"/Language=french\""));
        assert!(found[0].contains("\"/versionName=1.0 x & calc\""));
        new["HGLdlcs"] = json!([{ "id": "2" }]);
        assert_eq!(of(&new).len(), 2);
        new["scriptInterpreter"] = true.into();
        let found = of(&new);
        assert!(found[1].contains("scriptinterpreter.exe") && found[1].contains("/ProductId=2"));

        let old = json!({ "product": { "support_commands": [
            { "gameID": "1", "executable": "/setup.exe", "languages": ["Neutral"] },
            { "gameID": "2", "executable": "/setup.exe", "languages": ["Polish"] },
        ] } });
        assert_eq!(of(&old).len(), 1);
    }

    /// Les mêmes lignes que `elevated`, sans les droits administrateur.
    #[test]
    fn runs_every_command_in_a_line() {
        let dir = library::test_dir("gog commandes & co");
        let tool = dir.join("mon outil.exe");
        fs::copy("C:\\Windows\\System32\\certutil.exe", &tool).unwrap();
        let source = dir.join("source");
        fs::write(&source, "1").unwrap();
        let files = ["un fichier", "deux & trois"].map(|n| dir.join(n));
        let commands = files.each_ref().map(|file| {
            let paths = [&source, file].map(|p| p.to_string_lossy());
            command(&tool, &["-encode", &paths[0], &paths[1]])
        });
        let line = lines(&commands);
        assert_eq!(line.len(), 1);
        let status = Command::new("cmd.exe")
            .raw_arg(&line[0])
            .creation_flags(epic::CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .status();
        assert!(status.unwrap().success());
        for file in &files {
            assert!(file.is_file(), "{}", file.display());
        }
        let long = vec!["x".repeat(LINE_LIMIT / 2); 3];
        assert_eq!(lines(&long).len(), 3);
    }
}

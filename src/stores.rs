use crate::library::{Found, Launch, Scan};
use crate::{epic, gog, riot};
use serde_json::Value;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::System::Com::Urlmon::URLDownloadToFileW;
use winreg::RegKey;
use winreg::enums::{
    HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY,
    KEY_WOW64_64KEY,
};

thread_local! {
    /// Vrai : `download` échoue aussitôt, seules les images déjà gardées servent.
    pub static OFFLINE: Cell<bool> = const { Cell::new(false) };
}

const STEAM_KEY: &str = "Software\\Valve\\Steam";
const LOGIN_USERS: &str = "config\\loginusers.vdf";

pub const STORES: [&str; 5] = ["Steam", "Epic", "GOG", "EA", "Riot"];

/// `images` : dossier où garder les affiches téléchargées.
pub fn scan_all(images: &Path) -> Vec<Scan> {
    let results = [
        steam_root().map_or_else(Default::default, |root| steam(&root, images)),
        epic_games(&epic_data(), images),
        gog_games(images),
        (ea(), Vec::new()),
        (riot(), riot_owned(images)),
    ];
    STORES
        .into_iter()
        .zip(results)
        .map(|(store, (results, owned))| to_scan(store, results, owned))
        .collect()
}

/// Programme du launcher, retrouvé par le protocole qu'il déclare à Windows.
pub fn launcher_exe(store: &str) -> Option<PathBuf> {
    let scheme = match store {
        "Steam" => "steam",
        "Epic" => "com.epicgames.launcher",
        "GOG" => "goggalaxy",
        "EA" => "origin2",
        "Riot" => "riotclient",
        _ => return None,
    };
    let command: String = RegKey::predef(HKEY_CLASSES_ROOT)
        .open_subkey(format!("{scheme}\\shell\\open\\command"))
        .and_then(|k| k.get_value(""))
        .ok()?;
    let exe = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => command.split(" %1").next()?,
    };
    Some(PathBuf::from(exe)).filter(|p| p.is_file())
}

type Results = Vec<Result<Found, String>>;

fn to_scan(source: &str, results: Results, owned: Vec<Found>) -> Scan {
    let mut scan = Scan {
        source: source.into(),
        games: Vec::new(),
        owned,
        errors: Vec::new(),
    };
    for result in results {
        match result {
            Ok(game) => scan.games.push(game),
            Err(e) => scan.errors.push(e),
        }
    }
    scan
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{} : {e}", path.display()))
}

/// Fichiers d'un dossier. Dossier absent : launcher non installé, donc liste vide.
fn files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let list =
        || -> io::Result<Vec<PathBuf>> { fs::read_dir(dir)?.map(|e| Ok(e?.path())).collect() };
    match list() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        other => other.map_err(|e| format!("{} : {e}", dir.display())),
    }
}

fn has_extension(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

// ---------------------------------------------------------------- Steam

enum Vdf {
    Text(String),
    Map(Vec<(String, Vdf)>),
}

impl Vdf {
    fn get(&self, key: &str) -> Option<&Vdf> {
        match self {
            Vdf::Map(items) => items
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            Vdf::Text(_) => None,
        }
    }

    fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Vdf::Text(t) => Some(t),
            Vdf::Map(_) => None,
        }
    }
}

fn parse_vdf(text: &str) -> Option<Vdf> {
    fn string(chars: &mut std::str::Chars) -> Option<String> {
        let mut out = String::new();
        loop {
            match chars.next()? {
                '"' => return Some(out),
                '\\' => out.push(match chars.next()? {
                    'n' => '\n',
                    't' => '\t',
                    c => c,
                }),
                c => out.push(c),
            }
        }
    }
    fn map(chars: &mut std::str::Chars, root: bool) -> Option<Vdf> {
        let mut items = Vec::new();
        let mut key: Option<String> = None;
        loop {
            match chars.next() {
                None => return (root && key.is_none()).then_some(Vdf::Map(items)),
                Some('}') => return (!root && key.is_none()).then_some(Vdf::Map(items)),
                Some('{') => items.push((key.take()?, map(chars, false)?)),
                Some('"') => {
                    let s = string(chars)?;
                    match key.take() {
                        Some(k) => items.push((k, Vdf::Text(s))),
                        None => key = Some(s),
                    }
                }
                Some(c) if c.is_whitespace() => {}
                Some(_) => return None,
            }
        }
    }
    map(&mut text.chars(), true)
}

fn steam(root: &Path, images: &Path) -> (Results, Vec<Found>) {
    let played = steam_playtimes(root).unwrap_or_default();
    let mut owned = steam_owned(root, images);
    let mut results = steam_installed(root);
    for game in results.iter_mut().flatten().chain(&mut owned) {
        if let Some(&(minutes, last)) = played.get(&game.id) {
            game.playtime = Some(minutes);
            game.store_played = Some(last).filter(|&t| t > 0);
        }
    }
    (results, owned)
}

fn steam_root() -> Option<PathBuf> {
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(STEAM_KEY);
    let root: String = key.ok()?.get_value("SteamPath").ok()?;
    Some(root.replace('/', "\\").into())
}

/// Dossiers où Steam range ses jeux, le sien d'abord.
pub fn steam_libraries() -> Vec<PathBuf> {
    steam_root().map_or(Vec::new(), |root| libraries(&root, &mut Vec::new()))
}

/// Valeur d'une fiche de jeu Steam.
pub fn steam_field(manifest: &str, key: &str) -> Option<String> {
    let manifest = parse_vdf(manifest)?;
    manifest.get("AppState")?.text(key).map(String::from)
}

/// Nom d'un jeu possédé, et dossier que Steam lui donne.
pub fn steam_install_dir(app: &str) -> Option<(String, String)> {
    let wanted = HashSet::from([app.parse().ok()?]);
    let shards = files(&steam_root()?.join("appcache\\appinfo")).ok()?;
    shards.into_iter().find_map(|shard| {
        let (_, info) = parse_appinfo(&fs::read(shard).ok()?, &wanted)?.pop()?;
        let info = info.get("appinfo")?;
        let dir = info.get("config")?.text("installdir")?;
        // Un seul nom de dossier, jamais un chemin.
        let safe = Path::new(dir).file_name() == Some(OsStr::new(dir));
        safe.then_some((info.get("common")?.text("name")?.into(), dir.into()))
    })
}

fn libraries(root: &Path, results: &mut Results) -> Vec<PathBuf> {
    let mut libraries = Vec::new();
    let list = root.join("steamapps\\libraryfolders.vdf");
    if list.is_file() {
        match read(&list).map(|t| parse_vdf(&t)) {
            Ok(Some(vdf)) => {
                if let Some(Vdf::Map(items)) = vdf.get("libraryfolders") {
                    libraries.extend(
                        items
                            .iter()
                            .filter_map(|(_, v)| v.text("path"))
                            .map(PathBuf::from),
                    );
                }
            }
            Ok(None) => results.push(Err(format!("{} illisible", list.display()))),
            Err(e) => results.push(Err(e)),
        }
    }

    // La racine figure aussi dans la liste, mieux écrite : le registre met tout en minuscules.
    libraries.push(root.to_path_buf());
    let mut seen = HashSet::new();
    libraries.retain(|l| seen.insert(l.to_string_lossy().replace('/', "\\").to_lowercase()));
    libraries
}

fn steam_installed(root: &Path) -> Results {
    let mut results = Vec::new();
    for library in libraries(root, &mut results) {
        let apps = library.join("steamapps");
        match files(&apps) {
            Err(e) => results.push(Err(e)),
            Ok(paths) => {
                for path in paths.iter().filter(|p| has_extension(p, "acf")) {
                    results.extend(steam_game(root, &apps, path).transpose());
                }
            }
        }
    }
    results
}

fn steam_game(root: &Path, apps: &Path, manifest: &Path) -> Result<Option<Found>, String> {
    const REDISTRIBUTABLES: &str = "228980";
    const FULLY_INSTALLED: u32 = 4;

    let vdf = parse_vdf(&read(manifest)?);
    let fields = vdf
        .as_ref()
        .and_then(|v| v.get("AppState"))
        .and_then(|app| {
            Some((
                app.text("appid")?,
                app.text("name")?,
                app.text("installdir")?,
                app.text("StateFlags")?.parse::<u32>().ok()?,
            ))
        });
    let Some((id, name, dir, flags)) = fields else {
        return Err(format!("{} illisible", manifest.display()));
    };
    let install_dir = apps.join("common").join(dir);
    if id == REDISTRIBUTABLES || flags & FULLY_INSTALLED == 0 || !install_dir.is_dir() {
        return Ok(None);
    }
    let mut game = steam_found(root, id, name);
    game.install_dir = install_dir;
    game.launch = Launch::Uri(format!("steam://rungameid/{id}"));
    Ok(Some(game))
}

/// Jeu non installé, avec les images que Steam garde en cache.
fn steam_found(root: &Path, id: &str, name: &str) -> Found {
    let images = steam_images(&root.join("appcache\\librarycache").join(id));
    let image = |test: &dyn Fn(&str) -> bool| {
        let name = |p: &&PathBuf| test(&p.file_name().unwrap_or_default().to_string_lossy());
        images.iter().find(name).cloned()
    };
    // Certaines jaquettes n'existent que traduites : library_capsule_french.jpg.
    let cover = image(&|n| n == "library_600x900.jpg" || n == "library_capsule.jpg")
        .or_else(|| image(&|n| n.starts_with("library_capsule_")));
    Found {
        id: format!("steam:{id}"),
        name: name.into(),
        install_dir: PathBuf::new(),
        launch: Launch::Uri(format!("steam://install/{id}")),
        cover,
        hero: image(&|n| n == "library_hero.jpg"),
        // L'icône est la seule image nommée par son SHA-1.
        icon: image(&|n| {
            let stem = n.strip_suffix(".jpg").unwrap_or_default();
            stem.len() == 40 && stem.bytes().all(|b| b.is_ascii_hexdigit())
        }),
        playtime: None,
        store_played: None,
    }
}

/// Compte dont ce PC garde la connexion.
pub struct Account {
    /// Début des identifiants de ses jeux : « steam: » ou « riot: ».
    pub games: &'static str,
    pub login: String,
    pub name: String,
    /// Celui que le launcher ouvre tout seul.
    pub current: bool,
}

pub fn accounts() -> Vec<Account> {
    let mut accounts = steam_accounts();
    accounts.extend(riot_dir().map_or(Vec::new(), |dir| riot_accounts(&dir)));
    accounts
}

fn steam_accounts() -> Vec<Account> {
    let read = || {
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(STEAM_KEY)
            .ok()?;
        let root: String = key.get_value("SteamPath").ok()?;
        let current: String = key.get_value("AutoLoginUser").unwrap_or_default();
        let users = fs::read_to_string(Path::new(&root).join(LOGIN_USERS)).ok()?;
        saved_accounts(&users, &current)
    };
    read().unwrap_or_default()
}

/// Un compte sans connexion gardée demanderait son mot de passe : il n'est pas proposé.
fn saved_accounts(users: &str, current: &str) -> Option<Vec<Account>> {
    let users = parse_vdf(users)?;
    let Vdf::Map(users) = users.get("users")? else {
        return None;
    };
    let account = |(_, user): &(String, Vdf)| {
        let login = user.text("AccountName")?;
        (user.text("RememberPassword") == Some("1")).then(|| Account {
            games: "steam:",
            login: login.into(),
            name: user.text("PersonaName").unwrap_or(login).into(),
            current: login.eq_ignore_ascii_case(current),
        })
    };
    Some(users.iter().filter_map(account).collect())
}

/// Choisit le compte que Steam ouvrira. Steam doit être fermé : il réécrit ces réglages.
/// `login` vide : Steam montrera ses comptes et le bouton pour en ajouter un.
pub fn set_steam_account(login: &str) -> Result<(), String> {
    let key = rewrite_steam_users(|users| auto_login(users, login))?;
    key.set_value("AutoLoginUser", &login)
        .map_err(|e| format!("Changement de compte Steam : {e}"))
}

/// Retire un compte de la liste de Steam, qui doit être fermé. Ses jeux et sauvegardes restent.
pub fn forget_steam_account(login: &str) -> Result<(), String> {
    rewrite_steam_users(|users| without_user(users, login)).map(|_| ())
}

fn rewrite_steam_users(change: impl Fn(&str) -> Option<String>) -> Result<RegKey, String> {
    let error = |e: io::Error| format!("Changement de compte Steam : {e}");
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(STEAM_KEY)
        .map_err(error)?;
    let root: String = key.get_value("SteamPath").map_err(error)?;
    let file = Path::new(&root).join(LOGIN_USERS);
    let text = fs::read_to_string(&file).map_err(error)?;
    let text = change(&text).ok_or("Ce compte n'est plus enregistré dans Steam.")?;
    let partial = file.with_extension("vdf.tmp");
    fs::write(&partial, text).map_err(error)?;
    fs::rename(&partial, &file).map_err(error)?;
    Ok(key)
}

/// Enlève le bloc de `login`. Le reste du fichier ne change pas.
fn without_user(users: &str, login: &str) -> Option<String> {
    let (mut kept, mut block) = (String::new(), String::new());
    let (mut depth, mut mine, mut found) = (0, false, false);
    for line in users.split_inclusive('\n') {
        block += line;
        match line.trim() {
            "{" => depth += 1,
            "}" => depth -= 1,
            text => {
                let parts: Vec<&str> = text.split('"').collect();
                mine |= matches!(parts[..], [_, "AccountName", _, value, _] if value.eq_ignore_ascii_case(login));
                // Nom d'un bloc : son contenu suit.
                if depth < 2 {
                    continue;
                }
            }
        }
        if depth < 2 {
            if !mine {
                kept += &block;
            }
            found |= mine;
            mine = false;
            block.clear();
        }
    }
    found.then(|| kept + &block)
}

/// Marque `login` comme compte automatique, et lui seul. Vide : aucun compte ne l'est.
/// Le reste du fichier ne change pas.
fn auto_login(users: &str, login: &str) -> Option<String> {
    let (mut mine, mut found) = (false, login.is_empty());
    let lines: Vec<String> = users
        .split('\n')
        .map(|line| {
            let parts: Vec<&str> = line.split('"').collect();
            let [_, key, _, value, _] = parts[..] else {
                return line.into();
            };
            if key == "AccountName" {
                mine = value.eq_ignore_ascii_case(login);
                found |= mine;
            }
            if ["AutoLogin", "MostRecent"].contains(&key) {
                let (start, end) = line
                    .rsplit_once(&format!("\"{value}\""))
                    .unwrap_or((line, ""));
                return format!("{start}\"{}\"{end}", u8::from(mine));
            }
            line.into()
        })
        .collect();
    found.then(|| lines.join("\n"))
}

/// Minutes de jeu et dernier lancement, pour le compte Steam connecté en dernier.
fn steam_playtimes(root: &Path) -> Option<HashMap<String, (u64, u64)>> {
    let users = parse_vdf(&read(&root.join(LOGIN_USERS)).ok()?)?;
    let Vdf::Map(users) = users.get("users")? else {
        return None;
    };
    let number = |v: &Vdf, key: &str| v.text(key).and_then(|t| t.parse::<u64>().ok());
    let (user, _) = users.iter().max_by_key(|(_, u)| number(u, "timestamp"))?;
    // Le dossier du compte porte les 32 bits de poids faible de l'identifiant.
    let account = user.parse::<u64>().ok()? as u32;
    let config = root.join(format!("userdata\\{account}\\config\\localconfig.vdf"));
    let config = parse_vdf(&read(&config).ok()?)?;
    let mut apps = &config;
    for key in ["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"] {
        apps = apps.get(key)?;
    }
    let Vdf::Map(apps) = apps else { return None };
    let entry = |(id, app): &(String, Vdf)| {
        let last = number(app, "LastPlayed").unwrap_or(0);
        Some((format!("steam:{id}"), (number(app, "Playtime")?, last)))
    };
    Some(apps.iter().filter_map(entry).collect())
}

/// Jeux dont Steam garde une licence sur ce PC. Formats internes de Steam, non documentés :
/// au moindre doute on renvoie moins de jeux, jamais une erreur.
fn steam_owned(root: &Path, images: &Path) -> Vec<Found> {
    let cache = root.join("appcache");
    let licensed = fs::read(cache.join("packageinfo.vdf"))
        .map(|b| licensed_apps(&b))
        .unwrap_or_default();
    let mut games = Vec::new();
    for shard in files(&cache.join("appinfo")).unwrap_or_default() {
        let apps = fs::read(shard)
            .ok()
            .and_then(|b| parse_appinfo(&b, &licensed));
        for (id, info) in apps.unwrap_or_default() {
            let Some(common) = info.get("appinfo").and_then(|i| i.get("common")) else {
                continue;
            };
            let is_game = common
                .text("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("game"));
            let (true, Some(name)) = (is_game, common.text("name")) else {
                continue;
            };
            let id = id.to_string();
            let mut game = steam_found(root, &id, name);
            let asset = |kind: &str| steam_asset(common, &id, kind, images);
            game.cover = game.cover.or_else(|| asset("library_capsule"));
            game.hero = game.hero.or_else(|| asset("library_hero"));
            game.icon = game.icon.or_else(|| game.cover.clone());
            games.push(game);
        }
    }
    games
}

/// Image absente du cache de Steam, prise une fois sur son serveur d'images.
fn steam_asset(common: &Vdf, id: &str, kind: &str, images: &Path) -> Option<PathBuf> {
    let asset = common.get("library_assets_full")?.get(kind)?.get("image")?;
    let file = asset.text("french").or_else(|| asset.text("english"))?;
    let path = images.join(format!(
        "steam_{id}_{}",
        file.replace(['/', '\\', '.', ':'], "_")
    ));
    if !path.is_file() {
        let server = "https://shared.steamstatic.com/store_item_assets/steam/apps";
        download(&format!("{server}/{id}/{file}"), &path).ok()?;
    }
    Some(path)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<usize> {
    let word = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(word.try_into().ok()?) as usize)
}

fn licensed_apps(bytes: &[u8]) -> HashSet<u32> {
    const MAGIC: usize = 0x0656_5528;
    const FREE_FOR_ALL: usize = 0;
    // Avant les données : numéro (4), empreinte (20), révision (4), jeton (8).
    const HEADER: usize = 36;
    let mut apps = HashSet::new();
    let mut at = 8;
    if u32_at(bytes, 0) != Some(MAGIC) {
        return apps;
    }
    while let Some(package) = u32_at(bytes, at).filter(|&p| p != u32::MAX as usize) {
        at += HEADER;
        let Some(data) = parse_binary(bytes, &mut at, None) else {
            break;
        };
        let ids = data.get(&package.to_string()).and_then(|p| p.get("appids"));
        if let (Some(Vdf::Map(ids)), true) = (ids, package != FREE_FOR_ALL) {
            apps.extend(ids.iter().filter_map(|(_, id)| match id {
                Vdf::Text(id) => id.parse::<u32>().ok(),
                Vdf::Map(_) => None,
            }));
        }
    }
    apps
}

/// Un des 256 fichiers d'appinfo : en-tête de 44 octets, index, textes, puis les fiches.
fn parse_appinfo(bytes: &[u8], wanted: &HashSet<u32>) -> Option<Vec<(u32, Vdf)>> {
    const MAGIC: usize = 0x0756_442A;
    const HEADER: usize = 44;
    const CHECKSUM: usize = 20;
    if u32_at(bytes, 0)? != MAGIC {
        return None;
    }
    let count = u32_at(bytes, 16)?;
    let strings_at = HEADER.checked_add(u32_at(bytes, 20)?)?;
    let data_at = strings_at.checked_add(u32_at(bytes, 28)?)?;
    let strings: Vec<String> = bytes
        .get(strings_at..data_at)?
        .split(|&b| b == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    let mut apps = Vec::new();
    let mut entry = HEADER;
    for _ in 0..count {
        let id = u32_at(bytes, entry)? as u32;
        if wanted.contains(&id) {
            let mut at = data_at + u32_at(bytes, entry + 4)? + CHECKSUM;
            apps.push((id, parse_binary(bytes, &mut at, Some(&strings))?));
        }
        entry += 16 + u32_at(bytes, entry + 12)?;
    }
    Some(apps)
}

/// VDF binaire. Les clés sont écrites en toutes lettres, ou en numéros dans `keys`.
fn parse_binary(bytes: &[u8], at: &mut usize, keys: Option<&[String]>) -> Option<Vdf> {
    fn text(bytes: &[u8], at: &mut usize) -> Option<String> {
        let rest = bytes.get(*at..)?;
        let len = rest.iter().position(|&b| b == 0)?;
        *at += len + 1;
        Some(String::from_utf8_lossy(&rest[..len]).into_owned())
    }
    let mut items = Vec::new();
    loop {
        let kind = *bytes.get(*at)?;
        *at += 1;
        if kind == 8 {
            return Some(Vdf::Map(items));
        }
        let key = match keys {
            None => text(bytes, at)?,
            Some(keys) => {
                let key = keys.get(u32_at(bytes, *at)?)?.clone();
                *at += 4;
                key
            }
        };
        let value = match kind {
            0 => parse_binary(bytes, at, keys)?,
            1 => Vdf::Text(text(bytes, at)?),
            2 | 3 | 4 | 6 => {
                *at += 4;
                Vdf::Text(u32_at(bytes, *at - 4)?.to_string())
            }
            7 | 10 => {
                *at += 8;
                let long = bytes.get(*at - 8..*at)?.try_into().ok()?;
                Vdf::Text(u64::from_le_bytes(long).to_string())
            }
            _ => return None,
        };
        items.push((key, value));
    }
}

/// Steam range ses images à la racine du dossier ou dans des sous-dossiers nommés par hash.
fn steam_images(cache: &Path) -> Vec<PathBuf> {
    let entries = files(cache).unwrap_or_default();
    let (dirs, mut images): (Vec<_>, Vec<_>) = entries.into_iter().partition(|p| p.is_dir());
    images.extend(dirs.iter().flat_map(|d| files(d).unwrap_or_default()));
    images
}

// ---------------------------------------------------------------- Epic

fn epic_data() -> PathBuf {
    let program_data = std::env::var_os("ProgramData").unwrap_or("C:\\ProgramData".into());
    Path::new(&program_data).join("Epic\\EpicGamesLauncher\\Data")
}

fn epic_games(data: &Path, images: &Path) -> (Results, Vec<Found>) {
    let mut catalog = epic_catalog(&data.join("Catalog\\catcache.bin"));
    match &mut catalog {
        Value::Array(entries) => entries.extend(epic::catalog()),
        _ => catalog = epic::catalog().into(),
    }
    let by_epic = match files(&data.join("Manifests")) {
        Err(e) => vec![Err(e)],
        Ok(paths) => paths
            .iter()
            .filter(|p| has_extension(p, "item"))
            .filter_map(|p| {
                let game = read(p).and_then(|t| epic_game(&t, &catalog, images));
                game.transpose()
            })
            .collect(),
    };
    let owned: Vec<Found> = catalog
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| epic_owned(entry, &catalog, images))
        .collect();
    // Un jeu connu des deux est lancé par Gamarium : le premier de la liste l'emporte.
    let mut installed = epic_direct(&epic::installed(), &owned);
    installed.extend(by_epic);
    (installed, owned)
}

/// Jeux que Gamarium installe et lance lui-même.
fn epic_direct(games: &[Value], owned: &[Found]) -> Results {
    let game = |g: &Value| {
        let (app, dir) = (g["app_name"].as_str()?, g["install_path"].as_str()?);
        let dir = PathBuf::from(dir.replace('/', "\\"));
        let id = format!("epic:{app}");
        let known = owned.iter().find(|o| o.id == id);
        let icon = g["executable"].as_str().map(|exe| dir.join(exe));
        dir.is_dir().then(|| Found {
            name: known
                .map_or(g["title"].as_str().unwrap_or(app), |k| &k.name)
                .into(),
            launch: Launch::Uri(format!("{}{app}", epic::PREFIX)),
            cover: known.and_then(|k| k.cover.clone()),
            hero: known.and_then(|k| k.hero.clone()),
            install_dir: dir,
            id,
            icon,
            playtime: None,
            store_played: None,
        })
    };
    games.iter().filter_map(game).map(Ok).collect()
}

/// Fiches d'installation du launcher Epic pour ce jeu et ses extensions.
fn epic_manifests(data: &Path, app: &str) -> Vec<PathBuf> {
    let mut paths = files(&data.join("Manifests")).unwrap_or_default();
    paths.retain(|p| {
        let manifest = read(p).ok().filter(|_| has_extension(p, "item"));
        let manifest = manifest.and_then(|t| serde_json::from_str::<Value>(&t).ok());
        manifest.is_some_and(|m| m["AppName"] == app || m["MainGameAppName"] == app)
    });
    paths
}

/// Le launcher Epic a installé ce jeu lui-même.
pub fn epic_knows(app: &str) -> bool {
    !epic_manifests(&epic_data(), app).is_empty()
}

/// Jeu désinstallé : sans cela, le launcher Epic le croirait encore là.
pub fn forget_epic(app: &str) {
    for path in epic_manifests(&epic_data(), app) {
        let _ = fs::remove_file(path);
    }
}

/// Jeu du catalogue local, hors extensions. S'il est installé, son manifeste passe avant.
fn epic_owned(entry: &Value, catalog: &Value, images: &Path) -> Option<Found> {
    let is_game = entry["categories"]
        .as_array()?
        .iter()
        .any(|c| c["path"] == "games");
    let is_addon = entry["mainGameItem"]["id"]
        .as_str()
        .is_some_and(|id| !id.is_empty());
    let on_windows = |r: &&Value| {
        let platforms = r["platform"].as_array();
        platforms.is_some_and(|p| p.iter().any(|p| p == "Windows"))
    };
    let release = entry["releaseInfo"].as_array()?.iter().find(on_windows)?;
    if !is_game || is_addon {
        return None;
    }
    let (item, app) = (entry["id"].as_str()?, release["appId"].as_str()?);
    let cover = epic_image(catalog, item, "DieselGameBoxTall", images);
    Some(Found {
        id: format!("epic:{app}"),
        // Epic écrit « ? » à la place de ™ dans ce fichier.
        name: entry["title"].as_str()?.replace("? ", " "),
        install_dir: PathBuf::new(),
        launch: Launch::Uri(format!(
            "com.epicgames.launcher://apps/{}%3A{item}%3A{app}?action=install",
            entry["namespace"].as_str()?
        )),
        icon: cover.clone(),
        cover,
        hero: epic_image(catalog, item, "DieselGameBox", images),
        playtime: None,
        store_played: None,
    })
}

/// Catalogue gardé par le launcher Epic : du JSON en base64. Absent, on se passe d'images
/// et de jeux non installés.
fn epic_catalog(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&base64(&bytes)?).ok())
        .unwrap_or_default()
}

fn base64(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut buffer, mut bits) = (0u32, 0);
    for &c in text.trim_ascii_end().iter().take_while(|&&c| c != b'=') {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        buffer = buffer << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

/// Image du catalogue, téléchargée une fois. Hors ligne, on réessaie au scan suivant.
fn epic_image(catalog: &Value, item: &str, kind: &str, images: &Path) -> Option<PathBuf> {
    let entry = catalog.as_array()?.iter().find(|e| e["id"] == item)?;
    let image = entry["keyImages"]
        .as_array()?
        .iter()
        .find(|i| i["type"] == kind)?;
    let url = image["url"]
        .as_str()
        .filter(|u| u.starts_with("https://"))?;
    // Epic change le nom du fichier quand l'affiche change.
    let name: String = url
        .rsplit('/')
        .next()?
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let path = images.join(name);
    if !path.is_file() {
        download(url, &path).ok()?;
    }
    Some(path)
}

pub fn download(url: &str, path: &Path) -> io::Result<()> {
    if OFFLINE.get() {
        return Err(io::ErrorKind::NetworkUnreachable.into());
    }
    fs::create_dir_all(path.parent().unwrap_or(path))?;
    let partial = path.with_extension("tmp");
    let wide = |s: &OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let (wide_url, wide_path) = (wide(url.as_ref()), wide(partial.as_os_str()));
    // SAFETY: les deux chaînes finissent par un zéro et vivent jusqu'à la fin de l'appel.
    let code = unsafe {
        URLDownloadToFileW(
            std::ptr::null_mut(),
            wide_url.as_ptr(),
            wide_path.as_ptr(),
            0,
            std::ptr::null_mut(),
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    fs::rename(partial, path)
}

fn epic_game(json: &str, catalog: &Value, images: &Path) -> Result<Option<Found>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("manifeste illisible : {e}"))?;
    let text = |key: &str| {
        v[key]
            .as_str()
            .ok_or_else(|| format!("champ {key} absent d'un manifeste"))
    };
    let is_game = v["AppCategories"]
        .as_array()
        .is_none_or(|c| c.is_empty() || c.iter().any(|c| c == "games"));
    let install_dir = PathBuf::from(text("InstallLocation")?);
    if !is_game
        || v["bIsApplication"] == false
        || v["bIsIncompleteInstall"] == true
        || !install_dir.is_dir()
    {
        return Ok(None);
    }
    let app = text("AppName")?;
    let item = text("CatalogItemId")?;
    let icon = v["LaunchExecutable"]
        .as_str()
        .map(|exe| install_dir.join(exe));
    Ok(Some(Found {
        id: format!("epic:{app}"),
        name: text("DisplayName")?.into(),
        install_dir,
        launch: Launch::Uri(format!(
            "com.epicgames.launcher://apps/{}%3A{item}%3A{app}?action=launch&silent=true",
            text("CatalogNamespace")?
        )),
        cover: epic_image(catalog, item, "DieselGameBoxTall", images),
        hero: epic_image(catalog, item, "DieselGameBox", images),
        icon,
        playtime: None,
        store_played: None,
    }))
}

// ---------------------------------------------------------------- GOG

/// L'exécutable lancé fournit l'icône.
fn exe_icon(launch: &Launch) -> Option<PathBuf> {
    match launch {
        Launch::Exe { path, .. } => Some(path.clone()),
        Launch::Uri(_) => None,
    }
}

fn registry_views(path: &str) -> impl Iterator<Item = RegKey> {
    [KEY_WOW64_64KEY, KEY_WOW64_32KEY]
        .into_iter()
        .filter_map(move |view| {
            RegKey::predef(HKEY_LOCAL_MACHINE)
                .open_subkey_with_flags(path, KEY_READ | view)
                .ok()
        })
}

/// Installés, puis possédés si le joueur a connecté son compte.
fn gog_games(images: &Path) -> (Results, Vec<Found>) {
    let catalog = gog::catalog();
    let owned = catalog
        .iter()
        .filter_map(|(id, v)| gog_owned(id, v, images));
    let owned: Vec<Found> = owned.collect();
    // Un jeu connu des deux est géré par Gamarium : le premier de la liste l'emporte.
    let direct = gog::installed().into_iter().filter_map(|(id, game)| {
        let info = game.dir.join(format!("goggame-{id}.info"));
        read(&info)
            .and_then(|t| gog_game(&t, &id, &game.dir))
            .transpose()
    });
    let mut results: Results = direct.chain(gog_installed()).collect();
    for game in results.iter_mut().flatten() {
        if let Some(known) = owned.iter().find(|o| o.id == game.id) {
            (game.cover, game.hero) = (known.cover.clone(), known.hero.clone());
        }
    }
    (results, owned)
}

/// Jeu possédé, d'après sa fiche publique chez GOG.
fn gog_owned(id: &str, card: &Value, images: &Path) -> Option<Found> {
    let game = &card["game"];
    let mut systems = card["supported_operating_systems"].as_array()?.iter();
    let on_windows = systems.any(|s| s["slug"] == "windows");
    if card["type"] != "game" || !on_windows || game["visible_in_library"] == false {
        return None;
    }
    let image = |kind: &str| {
        let url = game[kind]["url_format"].as_str()?;
        let url = url.replace("{formatter}", "").replace("{ext}", "jpg");
        let path = images.join(format!("gog_{id}_{kind}"));
        let there = path.is_file()
            || url.starts_with("https://images.gog.com/") && download(&url, &path).is_ok();
        there.then_some(path)
    };
    let cover = image("vertical_cover");
    let title = [&card["title"]["*"], &game["title"]["*"]];
    Some(Found {
        id: format!("gog:{id}"),
        name: title.into_iter().find_map(Value::as_str)?.into(),
        install_dir: PathBuf::new(),
        launch: Launch::Uri(format!("goggalaxy://openGameView/{id}")),
        icon: cover.clone(),
        cover,
        hero: image("background"),
        playtime: None,
        store_played: None,
    })
}

/// Jeux installés par GOG Galaxy ou par un installateur du site.
fn gog_installed() -> Results {
    let mut results = Vec::new();
    for root in registry_views("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall") {
        for name in root.enum_keys().flatten() {
            let Some(id) = name.strip_suffix("_is1") else {
                continue;
            };
            let Ok(key) = root.open_subkey(&name) else {
                continue;
            };
            let value = |v: &str| key.get_value::<String, _>(v).unwrap_or_default();
            let dir = PathBuf::from(value("InstallLocation"));
            if id.bytes().all(|b| b.is_ascii_digit())
                && value("Publisher") == "GOG.com"
                && dir.is_dir()
            {
                let info = dir.join(format!("goggame-{id}.info"));
                results.extend(read(&info).and_then(|t| gog_game(&t, id, &dir)).transpose());
            }
        }
    }
    results
}

fn gog_game(json: &str, id: &str, dir: &Path) -> Result<Option<Found>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("jeu {id} illisible : {e}"))?;
    let is_dlc = v["rootGameId"].as_str().is_some_and(|root| root != id);
    let task = v["playTasks"]
        .as_array()
        .and_then(|tasks| tasks.iter().find(|t| t["isPrimary"] == true));
    let (false, Some(task)) = (is_dlc, task) else {
        return Ok(None);
    };
    let text = |key: &str| task[key].as_str().unwrap_or_default();
    let launch = if text("type") == "URLTask" {
        Launch::Uri(text("link").into())
    } else {
        let path = dir.join(text("path"));
        let work_dir = match text("workingDir") {
            "" => path.parent().unwrap_or(dir).to_path_buf(),
            sub => dir.join(sub),
        };
        Launch::Exe {
            path,
            args: text("arguments").into(),
            dir: work_dir,
        }
    };
    Ok(Some(Found {
        id: format!("gog:{id}"),
        name: v["name"].as_str().unwrap_or(id).into(),
        install_dir: dir.into(),
        cover: None,
        hero: None,
        icon: exe_icon(&launch),
        playtime: None,
        store_played: None,
        launch,
    }))
}

// ---------------------------------------------------------------- EA

/// Les jeux EA s'inscrivent sous SOFTWARE\<éditeur>\<jeu> avec une valeur "Install Dir".
fn ea() -> Results {
    let mut dirs = HashSet::new();
    let mut results = Vec::new();
    for software in registry_views("SOFTWARE") {
        for publisher in software.enum_keys().flatten() {
            let Ok(publisher) = software.open_subkey(publisher) else {
                continue;
            };
            for game in publisher.enum_keys().flatten() {
                let Ok(dir) = publisher
                    .open_subkey(game)
                    .and_then(|k| k.get_value::<String, _>("Install Dir"))
                else {
                    continue;
                };
                let dir = PathBuf::from(dir.trim_end_matches('\\'));
                let xml = dir.join("__Installer\\installerdata.xml");
                if xml.is_file() && dirs.insert(dir.to_string_lossy().to_lowercase()) {
                    let bytes = fs::read(&xml).map_err(|e| format!("{} : {e}", xml.display()));
                    results.push(bytes.and_then(|b| ea_game(&decode(&b), &dir)));
                }
            }
        }
    }
    results
}

fn decode(bytes: &[u8]) -> String {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => {
            let units: Vec<u16> = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn ea_game(xml: &str, dir: &Path) -> Result<Found, String> {
    let bad = |what: &str| format!("{} : {what}", dir.display());
    let doc = roxmltree::Document::parse(xml.trim_start_matches('\u{feff}'))
        .map_err(|e| bad(&e.to_string()))?;
    let all = |tag: &'static str| doc.descendants().filter(move |n| n.has_tag_name(tag));
    let child = |node: roxmltree::Node, tag: &str| {
        node.children()
            .find(|c| c.has_tag_name(tag))
            .and_then(|c| c.text())
            .unwrap_or_default()
            .trim()
            .to_string()
    };

    let id = all("contentID")
        .find_map(|n| n.text())
        .ok_or_else(|| bad("contentID absent"))?
        .trim();
    let title = all("gameTitle")
        .find(|n| n.attribute("locale") == Some("en_US"))
        .or_else(|| all("gameTitle").next())
        .and_then(|n| n.text())
        .map(str::trim);
    let folder = dir.file_name().unwrap_or_default().to_string_lossy();

    // filePath vaut "[HKEY_LOCAL_MACHINE\...\Install Dir]jeu.exe" : le crochet désigne `dir`.
    let launch = all("launcher")
        .filter(|n| !matches!(child(*n, "trial").as_str(), "1" | "true"))
        .map(|n| {
            let file = child(n, "filePath");
            let file = file.rsplit(']').next().unwrap_or_default();
            (
                dir.join(file.trim_start_matches('\\')),
                child(n, "parameters"),
            )
        })
        .find(|(path, _)| path.is_file())
        .map(|(path, args)| Launch::Exe {
            path,
            args,
            dir: dir.into(),
        })
        .unwrap_or_else(|| Launch::Uri(format!("origin2://game/launch?offerIds={id}")));

    Ok(Found {
        id: format!("ea:{id}"),
        name: title.unwrap_or(&folder).into(),
        install_dir: dir.into(),
        cover: None,
        hero: None,
        icon: exe_icon(&launch),
        playtime: None,
        store_played: None,
        launch,
    })
}

// ---------------------------------------------------------------- Riot

/// Jeux Riot pour Windows, tous gratuits : produit et nom.
const RIOT_GAMES: [(&str, &str); 5] = [
    ("bacon", "Legends of Runeterra"),
    ("league_of_legends", "League of Legends"),
    ("lion", "2XKO"),
    ("teamfighttactics", "Teamfight Tactics"),
    ("valorant", "VALORANT"),
];

const LION_COVER: &str = "https://www.riotgames.com/darkroom/900/c46cd7ad22e65b8bf49801f4c5881cd4:58a3417e4e2088f32e037499ebc230b7/2xko-homepage-productcard-2.png";
const LION_HERO: &str = "https://lion.secure.dyn.riotcdn.net/channels/public/rccontent/theme/product_details_background.jpg";

/// Dossier des jeux Riot : celui qui contient déjà le client.
pub fn riot_root() -> Option<PathBuf> {
    Some(launcher_exe("Riot")?.parent()?.parent()?.into())
}

/// Jeux proposés à l'installation, si le client Riot est là.
fn riot_owned(images: &Path) -> Vec<Found> {
    let Some(client) = launcher_exe("Riot") else {
        return Vec::new();
    };
    // Introuvable par son nom, l'affiche de 2XKO est prise sur le site de Riot.
    let image = |url: &str, file: &str| {
        let path = images.join(file);
        (path.is_file() || download(url, &path).is_ok()).then_some(path)
    };
    let game = |(product, name): (&str, &str)| Found {
        id: format!("riot:{product}.live"),
        name: name.into(),
        install_dir: PathBuf::new(),
        cover: (product == "lion")
            .then(|| image(LION_COVER, "riot_2xko_affiche"))
            .flatten(),
        hero: (product == "lion")
            .then(|| image(LION_HERO, "riot_2xko_bandeau"))
            .flatten(),
        icon: None,
        playtime: None,
        store_played: None,
        launch: Launch::Exe {
            dir: client.parent().unwrap_or(&client).into(),
            path: client.clone(),
            args: format!("--launch-product={product} --launch-patchline=live"),
        },
    };
    RIOT_GAMES.into_iter().map(game).collect()
}

const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";

/// Installation effacée : sans cela, Windows proposerait encore de désinstaller le jeu.
pub fn forget_riot(id: &str) {
    let key = format!("{UNINSTALL_KEY}\\Riot Game {id}");
    let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey(key);
}

pub fn riot() -> Results {
    let Ok(root) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY) else {
        return Vec::new();
    };
    // Riot écrit la clé dès le début de l'installation.
    let finished = |name: &str| {
        let id = name.strip_prefix("Riot Game ");
        id.is_none_or(|id| riot::unfinished(id).is_none())
    };
    root.enum_keys()
        .flatten()
        .filter(|name| finished(name))
        .filter_map(|name| {
            let key = root.open_subkey(&name).ok()?;
            riot_game(&name, |v| key.get_value(v).unwrap_or_default())
        })
        .map(Ok)
        .collect()
}

/// Clé « Riot Game valorant.live » : produit, puis version. Le client Riot lui-même n'a pas de version.
fn riot_game(key: &str, value: impl Fn(&str) -> String) -> Option<Found> {
    let id = key.strip_prefix("Riot Game ")?;
    let (product, patchline) = id.split_once('.').filter(|(_, p)| !p.is_empty())?;
    let path = |v: &str| PathBuf::from(value(v).replace('/', "\\"));
    let install_dir = path("InstallLocation");
    if !install_dir.is_dir() {
        return None;
    }
    // Les jeux se lancent par le client Riot, dont le chemin ouvre la commande de désinstallation.
    let client = PathBuf::from(value("UninstallString").split('"').nth(1)?);
    let name = Some(value("DisplayName")).filter(|n| !n.is_empty());
    Some(Found {
        id: format!("riot:{id}"),
        name: name.unwrap_or_else(|| product.into()),
        install_dir,
        cover: None,
        hero: None,
        icon: Some(path("DisplayIcon")),
        playtime: None,
        store_played: None,
        launch: Launch::Exe {
            dir: client.parent()?.into(),
            path: client,
            args: format!("--launch-product={product} --launch-patchline={patchline}"),
        },
    })
}

const RIOT_SETTINGS: &str = "RiotGamesPrivateSettings.yaml";
const RIOT_DATA: &str = "Riot Client\\Data";
/// Comptes mis de côté. À côté des fichiers de Riot, et pas dans les données de Gamarium : ils
/// valent une connexion, donc jamais dans un dossier que le joueur pourrait partager.
const RIOT_SAVED: &str = "Gamarium";

pub fn riot_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Riot Games");
    dir.join(RIOT_DATA).is_dir().then_some(dir)
}

/// Le compte ouvert, puis ceux mis de côté.
fn riot_accounts(dir: &Path) -> Vec<Account> {
    let read = |data: &Path, current: bool| {
        let text = fs::read_to_string(data.join(RIOT_SETTINGS)).ok()?;
        let (login, name) = riot_account(&text)?;
        Some(Account {
            games: "riot:",
            login,
            name,
            current,
        })
    };
    let mut accounts: Vec<Account> = read(&dir.join(RIOT_DATA), true).into_iter().collect();
    for saved in fs::read_dir(dir.join(RIOT_SAVED))
        .into_iter()
        .flatten()
        .flatten()
    {
        let account = read(&saved.path(), false);
        // Reconnecté à la main dans Riot : la copie est périmée.
        accounts.extend(account.filter(|a| accounts.iter().all(|b| a.login != b.login)));
    }
    accounts
}

/// Identifiant et pseudo du compte, lus dans le jeton d'identité (JWT).
fn riot_account(settings: &str) -> Option<(String, String)> {
    let mut lines = settings.lines().map(str::trim);
    let token = lines.find_map(|line| line.strip_prefix("id_token:"))?;
    let payload = token.trim().trim_matches('"').split('.').nth(1)?;
    let payload: Value = serde_json::from_slice(&base64(payload.as_bytes())?).ok()?;
    let id = payload.get("sub")?.as_str()?;
    // Sert de nom de dossier.
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    let name = payload.pointer("/acct/game_name").and_then(Value::as_str);
    let name = name.filter(|n| !n.is_empty()).unwrap_or("compte Riot");
    Some((id.into(), name.into()))
}

/// Met de côté la connexion ouverte et remet celle de `login`. Le client Riot doit être fermé.
/// `login` vide : aucune connexion remise, Riot montrera sa page de connexion.
/// Chaque connexion est déplacée, jamais copiée : Riot renouvelle ses jetons, une copie périmerait.
pub fn set_riot_account(dir: &Path, login: &str) -> Result<(), String> {
    let error = |e: io::Error| format!("Changement de compte Riot : {e}");
    let (live, saved) = (dir.join(RIOT_DATA), dir.join(RIOT_SAVED));
    let target = saved.join(login);
    if !login.is_empty() && !target.join(RIOT_SETTINGS).is_file() {
        return Err("Ce compte Riot n'est plus enregistré.".into());
    }
    let settings = live.join(RIOT_SETTINGS);
    let text = match fs::read_to_string(&settings) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        text => text.map_err(error)?,
    };
    let mine = match riot_account(&text) {
        Some((id, _)) if id == login => return Ok(()),
        Some((id, _)) => Some(saved.join(id)),
        // Une connexion illisible serait perdue.
        None if text.contains("refresh_token:") => {
            return Err("Changement de compte Riot : compte ouvert non reconnu.".into());
        }
        None => None,
    };
    if let Some(mine) = &mine {
        if mine.is_dir() {
            fs::remove_dir_all(mine).map_err(error)?;
        }
        if let Err(e) = move_riot(&live, mine) {
            let _ = move_riot(mine, &live);
            return Err(error(e));
        }
    }
    let opened = if login.is_empty() {
        // Sans l'identifiant de l'appareil, Riot redemanderait un code par e-mail.
        fs::write(&settings, yaml_section(&text, "rso-authenticator"))
    } else {
        move_riot(&target, &live).and_then(|()| fs::remove_dir_all(&target))
    };
    opened.map_err(|e| {
        if !login.is_empty() {
            let _ = move_riot(&live, &target);
        }
        if let Some(mine) = &mine {
            let _ = move_riot(mine, &live);
        }
        error(e)
    })
}

/// Efface une connexion mise de côté. Le compte ouvert n'est pas touché.
pub fn forget_riot_account(dir: &Path, login: &str) -> Result<(), String> {
    let saved = dir.join(RIOT_SAVED).join(login);
    // Vide, `login` désignerait tous les comptes.
    if login.is_empty() || !saved.join(RIOT_SETTINGS).is_file() {
        return Err("Ce compte Riot n'est plus enregistré.".into());
    }
    fs::remove_dir_all(saved).map_err(|e| format!("Retrait du compte Riot : {e}"))
}

/// Un élément absent de `from` ne touche pas à celui de `to`.
fn move_riot(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for name in [RIOT_SETTINGS, "Sessions"] {
        let (from, to) = (from.join(name), to.join(name));
        if !from.exists() {
            continue;
        }
        if to.is_dir() {
            fs::remove_dir_all(&to)?;
        }
        fs::rename(from, to)?;
    }
    Ok(())
}

/// Une section de premier niveau, avec son titre.
fn yaml_section(text: &str, name: &str) -> String {
    let mut inside = false;
    text.split_inclusive('\n')
        .filter(|line| {
            if !line.starts_with([' ', '\r', '\n']) {
                inside = line.trim_end() == format!("{name}:");
            }
            inside
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::test_dir;

    #[test]
    fn steam_library() {
        let root = test_dir("steam");
        let apps = root.join("steamapps");
        let cache = root.join("appcache\\librarycache\\10\\hash");
        for dir in ["common\\Jeu", "common\\Redist", "common\\Partiel"] {
            fs::create_dir_all(apps.join(dir)).unwrap();
        }
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("library_capsule.jpg"), "").unwrap();
        let icon = cache.with_file_name(format!("{}.jpg", "a1".repeat(20)));
        fs::write(&icon, "").unwrap();
        let escaped = root.to_string_lossy().replace('\\', "\\\\").to_uppercase();
        fs::write(
            apps.join("libraryfolders.vdf"),
            format!("\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\"{escaped}\"\n\t}}\n}}"),
        )
        .unwrap();
        for (id, dir, flags) in [
            ("10", "Jeu", 6),
            ("228980", "Redist", 4),
            ("11", "Partiel", 2),
            ("12", "Absent", 4),
        ] {
            fs::write(
                apps.join(format!("appmanifest_{id}.acf")),
                format!("\"AppState\" {{ \"appid\" \"{id}\" \"name\" \"Un \\\"jeu\\\"\" \"StateFlags\" \"{flags}\" \"installdir\" \"{dir}\" \"UserConfig\" {{ }} }}"),
            )
            .unwrap();
        }
        fs::write(apps.join("appmanifest_13.acf"), "\"AppState\" { \"appid\"").unwrap();

        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(
            root.join("config\\loginusers.vdf"),
            r#""users" { "76561197960265729" { "timestamp" "5" } "76561197960265730" { "timestamp" "9" } }"#,
        )
        .unwrap();
        let user = root.join("userdata\\2\\config");
        fs::create_dir_all(&user).unwrap();
        fs::write(
            user.join("localconfig.vdf"),
            r#""UserLocalConfigStore" { "Software" { "Valve" { "Steam" { "apps" { "10" { "LastPlayed" "77" "Playtime" "125" } } } } } }"#,
        )
        .unwrap();

        let (results, owned) = steam(&root, &root);
        let scan = to_scan("Steam", results, owned);
        assert_eq!(scan.games[0].playtime, Some(125));
        assert_eq!(scan.games[0].store_played, Some(77));
        assert_eq!(scan.errors.len(), 1);
        assert_eq!(scan.games.len(), 1);
        assert_eq!(scan.games[0].name, "Un \"jeu\"");
        assert_eq!(
            scan.games[0].launch,
            Launch::Uri("steam://rungameid/10".into())
        );
        assert!(scan.games[0].cover.is_some() && scan.games[0].hero.is_none());
        assert_eq!(scan.games[0].icon, Some(icon));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn steam_binary_files() {
        let word = |n: u32| n.to_le_bytes().to_vec();
        // Paquet 7, qui contient le jeu 10, puis la fin.
        let package = [
            word(0x0656_5528),
            word(1),
            word(7),
            vec![0; 32],
            b"\x007\0\x00appids\0\x020\0".to_vec(),
            word(10),
            vec![8, 8, 8],
            word(u32::MAX),
        ]
        .concat();
        let licensed = licensed_apps(&package);
        assert_eq!(licensed, HashSet::from([10]));

        // Deux fiches ; seule la seconde est possédée. Clés : 0 = appinfo, 1 = name.
        let record = |name: &str| {
            [
                vec![0; 20],
                vec![0],
                word(0),
                vec![1],
                word(1),
                name.into(),
                vec![0, 8, 8],
            ]
            .concat()
        };
        let (other, mine) = (record("Autre"), record("Le jeu"));
        let index = [
            word(9),
            word(0),
            word(other.len() as u32),
            word(4),
            word(0),
            word(10),
            word(other.len() as u32),
            word(mine.len() as u32),
            word(0),
        ]
        .concat();
        let strings = b"appinfo\0name\0";
        let mut file = [
            word(0x0756_442A),
            word(1),
            word(0),
            word(256),
            word(2),
            word(index.len() as u32),
            word(2),
            word(strings.len() as u32),
            word(0),
            word(0),
            word(0),
        ]
        .concat();
        file.extend([index, strings.to_vec(), other, mine].concat());
        let apps = parse_appinfo(&file, &licensed).unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(
            apps[0].1.get("appinfo").unwrap().text("name"),
            Some("Le jeu")
        );

        // Fichier coupé n'importe où : pas de panique.
        for end in 0..file.len() {
            parse_appinfo(&file[..end], &licensed);
            licensed_apps(&package[..end.min(package.len())]);
        }
    }

    #[test]
    fn epic_owned_games() {
        let entry = |main: &str, category: &str| {
            serde_json::json!({
                "id": "item", "title": "Jeu? 24", "namespace": "ns", "mainGameItem": {"id": main},
                "categories": [{"path": category}],
                "releaseInfo": [{"appId": "App", "platform": ["Windows"]}]
            })
        };
        let owned = |e: Value| epic_owned(&e, &Value::Null, Path::new(""));
        let game = owned(entry("", "games")).unwrap();
        assert_eq!(game.name, "Jeu 24");
        assert_eq!(
            game.launch,
            Launch::Uri("com.epicgames.launcher://apps/ns%3Aitem%3AApp?action=install".into())
        );
        assert!(owned(entry("autre", "games")).is_none());
        assert!(owned(entry("", "engines")).is_none());
    }

    #[test]
    fn epic_games_without_launcher() {
        let dir = test_dir("epic_direct");
        let game = |app: &str, path: &Path| serde_json::json!({ "app_name": app, "title": "Titre", "install_path": path, "executable": "a.exe" });
        let games = [game("Sugar", &dir), game("Parti", &dir.join("absent"))];
        let found = epic_direct(&games, &[]);
        let [Ok(found)] = &found[..] else {
            panic!("{found:?}");
        };
        assert_eq!(
            (found.id.as_str(), found.name.as_str()),
            ("epic:Sugar", "Titre")
        );
        assert_eq!(found.launch, Launch::Uri("legendary:Sugar".into()));

        let manifests = dir.join("Manifests");
        fs::create_dir_all(&manifests).unwrap();
        for (file, app, main) in [
            ("1.item", "Sugar", "Sugar"),
            ("2.item", "Dlc", "Sugar"),
            ("3.item", "Autre", "Autre"),
        ] {
            let text = serde_json::json!({ "AppName": app, "MainGameAppName": main });
            fs::write(manifests.join(file), text.to_string()).unwrap();
        }
        assert_eq!(epic_manifests(&dir, "Sugar").len(), 2);
        assert!(epic_manifests(&dir, "Rien").is_empty());
    }

    #[test]
    fn epic_keeps_games_only() {
        let dir = std::env::temp_dir();
        let images = test_dir("epic");
        fs::write(images.join("affiche_1"), "").unwrap();
        let json = r#"[{"id":"item","keyImages":[
            {"type":"DieselGameBoxTall","url":"https://e/affiche-1"},
            {"type":"DieselGameBox","url":"http://e/non-chiffre"}]}]"#;
        let catalog: Value = serde_json::from_str(json).unwrap();
        let manifest = |app: bool, category: &str| {
            serde_json::json!({
                "DisplayName": "Jeu", "AppName": "Sugar", "CatalogNamespace": "ns",
                "CatalogItemId": "item", "InstallLocation": dir, "bIsApplication": app,
                "bIsIncompleteInstall": false, "AppCategories": ["public", category]
            })
            .to_string()
        };
        let game = epic_game(&manifest(true, "games"), &catalog, &images)
            .unwrap()
            .unwrap();
        assert_eq!(
            game.launch,
            Launch::Uri(
                "com.epicgames.launcher://apps/ns%3Aitem%3ASugar?action=launch&silent=true".into()
            )
        );
        assert!(
            epic_game(&manifest(false, "games"), &catalog, &images)
                .unwrap()
                .is_none()
        );
        assert!(
            epic_game(&manifest(true, "plugins"), &catalog, &images)
                .unwrap()
                .is_none()
        );
        assert!(epic_game("", &catalog, &images).is_err());
        // Image déjà là : pas de réseau. Adresse non chiffrée : refusée.
        assert_eq!(game.cover, Some(images.join("affiche_1")));
        assert_eq!(game.hero, None);
        fs::remove_dir_all(images).unwrap();
    }

    #[test]
    fn base64_decoding() {
        assert_eq!(base64(b"W3siYSI6MX1d\r\n").unwrap(), b"[{\"a\":1}]");
        assert_eq!(base64(b"YQ==").unwrap(), b"a");
        assert!(base64(b"a?b").is_none());
    }

    #[test]
    fn gog_owned_games() {
        OFFLINE.set(true);
        let images = crate::library::test_dir("gog_owned");
        std::fs::write(images.join("gog_1_vertical_cover"), "").unwrap();
        let mut card = serde_json::json!({
            "type": "game",
            "title": { "*": "Un jeu" },
            "supported_operating_systems": [{ "slug": "windows" }],
            "game": {
                "visible_in_library": true,
                "vertical_cover": { "url_format": "https://images.gog.com/a{formatter}.{ext}" },
                "background": { "url_format": "https://ailleurs.example/a{formatter}.{ext}" },
            },
        });
        let game = gog_owned("1", &card, &images).unwrap();
        assert_eq!((game.id.as_str(), game.name.as_str()), ("gog:1", "Un jeu"));
        assert!(game.cover.is_some() && game.hero.is_none());
        card["supported_operating_systems"][0]["slug"] = "osx".into();
        assert!(gog_owned("1", &card, &images).is_none());
    }

    #[test]
    fn gog_primary_task_and_dlc() {
        let json = r#"{"gameId":"1","rootGameId":"1","name":"Jeu","playTasks":[
            {"type":"FileTask","path":"outil.exe"},
            {"isPrimary":true,"type":"FileTask","path":"bin\\jeu.exe","arguments":"-a \"b c\""}]}"#;
        let game = gog_game(json, "1", Path::new("C:\\J")).unwrap().unwrap();
        assert_eq!(
            game.launch,
            Launch::Exe {
                path: "C:\\J\\bin\\jeu.exe".into(),
                args: "-a \"b c\"".into(),
                dir: "C:\\J\\bin".into()
            }
        );
        assert!(
            gog_game(
                &json.replace("\"rootGameId\":\"1\"", "\"rootGameId\":\"9\""),
                "1",
                Path::new("C:\\J")
            )
            .unwrap()
            .is_none()
        );
    }

    /// Faux fichier de connexion Riot. « {"sub":"a-1","acct":{"game_name":"Un"}} » pour « a-1 ».
    fn riot_settings(payload: &str) -> String {
        format!(
            "psl:\n    authorization:\n        riot-client:\n            id_token: \"e30.{payload}.x\"\n            refresh_token: \"r-{payload}\"\nrso-authenticator:\n    tdid:\n        value: \"appareil\"\n"
        )
    }
    const RIOT_A: &str = "eyJzdWIiOiJhLTEiLCJhY2N0Ijp7ImdhbWVfbmFtZSI6IlVuIn19";
    const RIOT_B: &str = "eyJzdWIiOiJiLTIiLCJhY2N0Ijp7ImdhbWVfbmFtZSI6IkRldXgifX0";

    #[test]
    fn riot_accounts_are_swapped() {
        let dir = test_dir("riot");
        let live = dir.join(RIOT_DATA);
        fs::create_dir_all(live.join("Sessions\\un")).unwrap();
        fs::write(live.join(RIOT_SETTINGS), riot_settings(RIOT_A)).unwrap();
        let list = || {
            let accounts = riot_accounts(&dir).into_iter();
            accounts.map(|a| (a.name, a.current)).collect::<Vec<_>>()
        };
        assert_eq!(list(), [("Un".to_string(), true)]);

        // Nouveau compte : plus de connexion, mais l'appareil reste connu.
        set_riot_account(&dir, "").unwrap();
        assert_eq!(list(), [("Un".to_string(), false)]);
        assert!(!live.join("Sessions").exists());
        let empty = fs::read_to_string(live.join(RIOT_SETTINGS)).unwrap();
        assert!(empty.starts_with("rso-authenticator:") && empty.contains("appareil"));
        assert!(!empty.contains("token"));

        fs::write(live.join(RIOT_SETTINGS), riot_settings(RIOT_B)).unwrap();
        assert_eq!(
            list(),
            [("Deux".to_string(), true), ("Un".to_string(), false)]
        );
        set_riot_account(&dir, "a-1").unwrap();
        assert_eq!(
            list(),
            [("Un".to_string(), true), ("Deux".to_string(), false)]
        );
        assert!(live.join("Sessions\\un").is_dir());
        let back = fs::read_to_string(live.join(RIOT_SETTINGS)).unwrap();
        assert_eq!(back, riot_settings(RIOT_A));

        // Refus sans rien toucher : compte inconnu, puis connexion illisible.
        assert!(set_riot_account(&dir, "c-3").is_err());
        let odd = "            refresh_token: \"r\"\n";
        fs::write(live.join(RIOT_SETTINGS), odd).unwrap();
        assert!(set_riot_account(&dir, "b-2").is_err());
        assert_eq!(fs::read_to_string(live.join(RIOT_SETTINGS)).unwrap(), odd);
        assert!(dir.join(RIOT_SAVED).join("b-2").is_dir());
    }

    #[test]
    fn riot_uninstall_key() {
        let value = |v: &str| {
            match v {
                "DisplayName" => "VALORANT",
                "InstallLocation" => "C:/Windows",
                "DisplayIcon" => "C:/R/valorant.live.ico",
                "UninstallString" => {
                    r#""C:\R\RiotClientServices.exe" --uninstall-product=valorant"#
                }
                _ => "",
            }
            .to_string()
        };
        let game = riot_game("Riot Game valorant.live", value).unwrap();
        assert_eq!(
            (game.id.as_str(), game.name.as_str()),
            ("riot:valorant.live", "VALORANT")
        );
        assert_eq!(
            game.launch,
            Launch::Exe {
                path: "C:\\R\\RiotClientServices.exe".into(),
                args: "--launch-product=valorant --launch-patchline=live".into(),
                dir: "C:\\R".into()
            }
        );
        assert!(riot_game("Riot Game Riot_Client.", value).is_none());
        assert!(riot_game("Autre", value).is_none());
        let removed = |v: &str| {
            if v == "InstallLocation" {
                "C:/absent".into()
            } else {
                value(v)
            }
        };
        assert!(riot_game("Riot Game valorant.live", removed).is_none());
    }

    #[test]
    fn ea_manifest() {
        let dir = test_dir("ea");
        fs::write(dir.join("jeu.exe"), "").unwrap();
        let xml = r#"<?xml version="1.0"?><DiPManifest>
            <contentIDs><contentID>1234</contentID></contentIDs>
            <gameTitles><gameTitle locale="fr_FR">Le jeu</gameTitle><gameTitle locale="en_US">The Game</gameTitle></gameTitles>
            <runtime>
              <launcher><filePath>[HKEY_LOCAL_MACHINE\SOFTWARE\EA Games\Jeu\Install Dir]jeu.exe</filePath><trial>1</trial><parameters>-trial</parameters></launcher>
              <launcher><filePath>[HKEY_LOCAL_MACHINE\SOFTWARE\EA Games\Jeu\Install Dir]jeu.exe</filePath><trial>0</trial></launcher>
            </runtime></DiPManifest>"#;
        let game = ea_game(xml, &dir).unwrap();
        assert_eq!(
            (game.id.as_str(), game.name.as_str()),
            ("ea:1234", "The Game")
        );
        assert!(
            matches!(&game.launch, Launch::Exe { path, args, .. } if path == &dir.join("jeu.exe") && args.is_empty())
        );

        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(xml.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode(&utf16), xml);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn steam_account_switch() {
        let users = "\"users\"\n{\n\t\"1\"\n\t{\n\t\t\"AccountName\"\t\t\"un\"\n\t\t\"PersonaName\"\t\t\"1\"\n\t\t\"RememberPassword\"\t\t\"1\"\n\t\t\"AutoLogin\"\t\t\"1\"\n\t}\n\t\"2\"\n\t{\n\t\t\"AccountName\"\t\t\"deux\"\n\t\t\"PersonaName\"\t\t\"Deux\"\n\t\t\"RememberPassword\"\t\t\"1\"\n\t\t\"AutoLogin\"\t\t\"0\"\n\t}\n\t\"3\"\n\t{\n\t\t\"AccountName\"\t\t\"trois\"\n\t\t\"RememberPassword\"\t\t\"0\"\n\t}\n}\n";
        let list = saved_accounts(users, "UN").unwrap();
        let list: Vec<_> = list.iter().map(|a| (a.name.as_str(), a.current)).collect();
        assert_eq!(list, [("1", true), ("Deux", false)]);

        let switched = auto_login(users, "deux").unwrap();
        assert_eq!(auto_login(&switched, "un").unwrap(), users);
        let parsed = parse_vdf(&switched).unwrap();
        let auto = |id| {
            parsed
                .get("users")
                .unwrap()
                .get(id)
                .unwrap()
                .text("AutoLogin")
        };
        assert_eq!((auto("1"), auto("2")), (Some("0"), Some("1")));
        assert!(auto_login(users, "absent").is_none());
        let none = auto_login(users, "").unwrap();
        assert!(!none.contains("\"AutoLogin\"\t\t\"1\""));
        assert_eq!(auto_login(&none, "un").unwrap(), users);

        let left = without_user(users, "DEUX").unwrap();
        let start = users.find("\t\"2\"").unwrap();
        let end = users.find("\t\"3\"").unwrap();
        assert_eq!(left, format!("{}{}", &users[..start], &users[end..]));
        assert!(without_user(users, "absent").is_none());
    }

    #[test]
    fn riot_account_is_forgotten_alone() {
        let dir = test_dir("oubli-riot");
        for login in ["a", "b"] {
            let saved = dir.join(RIOT_SAVED).join(login);
            fs::create_dir_all(&saved).unwrap();
            fs::write(saved.join(RIOT_SETTINGS), "").unwrap();
        }
        assert!(forget_riot_account(&dir, "").is_err());
        assert!(forget_riot_account(&dir, "absent").is_err());
        forget_riot_account(&dir, "a").unwrap();
        assert!(!dir.join(RIOT_SAVED).join("a").exists());
        assert!(dir.join(RIOT_SAVED).join("b").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}

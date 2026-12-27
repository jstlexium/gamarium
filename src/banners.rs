use crate::library::{Found, Launch, Scan};
use crate::stores::{OFFLINE, download};
use serde_json::Value;
use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

/// Recherches d'affiches en même temps.
const SEARCHES: usize = 6;
/// Un jeu introuvable n'est plus cherché pendant une semaine.
const RETRY: Duration = Duration::from_secs(7 * 86_400);

/// Adresses de l'affiche et, si elle existe, de l'image large.
type Urls = (String, Option<String>);

/// Donne une affiche à chaque jeu dont la plateforme n'en fournit pas : celle du même jeu sur une
/// autre plateforme, sinon celle trouvée en ligne par son nom, téléchargée une fois.
pub fn fill(scans: &mut [Scan], images: &Path) {
    let games = |s: &Scan| s.games.iter().chain(&s.owned).cloned().collect::<Vec<_>>();
    let known: HashMap<String, _> = scans
        .iter()
        .flat_map(games)
        .filter_map(|g| Some((key(&g.name), (g.cover?, g.hero))))
        .collect();
    let mut missing: HashMap<String, Vec<&mut Found>> = HashMap::new();
    for game in scans
        .iter_mut()
        .flat_map(|s| s.games.iter_mut().chain(&mut s.owned))
        .filter(|g| g.cover.is_none())
    {
        missing.entry(key(&game.name)).or_default().push(game);
    }
    missing.remove("");
    let missing = Mutex::new(missing.into_iter());
    let offline = OFFLINE.get();
    let work = || {
        // Réglage propre à chaque fil.
        OFFLINE.set(offline);
        loop {
            let next = missing.lock().unwrap().next();
            let Some((key, games)) = next else { return };
            let found = known.get(&key).cloned();
            let found = found.or_else(|| games.iter().find_map(|g| online(g, &key, images)));
            for game in games {
                if let Some((cover, hero)) = found.clone() {
                    game.cover = Some(cover);
                    game.hero = game.hero.take().or(hero);
                }
            }
        }
    };
    thread::scope(|scope| {
        for _ in 0..SEARCHES {
            scope.spawn(work);
        }
    });
    // Sans icône : l'affiche, sinon l'icône du programme lancé.
    for game in scans.iter_mut().flat_map(|s| &mut s.games) {
        if game.icon.is_none() {
            game.icon = game.cover.clone().or_else(|| match &game.launch {
                Launch::Exe { path, .. } => Some(path.clone()),
                _ => None,
            });
        }
    }
}

/// Lettres et chiffres seulement : « Rocket League® » et « Rocket League » sont le même jeu.
pub fn key(name: &str) -> String {
    let mut key = plain(name);
    key.retain(char::is_alphanumeric);
    key
}

/// Minuscules sans accents, pour ranger « Écho » avant « Fable ».
pub fn plain(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// Boîtes DS et 3DS sur GameTDB, la française d'abord. Le code officiel du jeu est lu dans son
/// fichier : le nom du fichier peut être traduit ou abrégé.
fn boxes(rom: &Path) -> Vec<String> {
    let mut head = Vec::new();
    let read = fs::File::open(rom).and_then(|f| f.take(0x4160).read_to_end(&mut head));
    let Some((console, code)) = read.ok().and_then(|_| product(rom, &head)) else {
        return Vec::new();
    };
    ["FR", "EN", "US", "JA"]
        .iter()
        .flat_map(|region| {
            ["coverHQ", "coverM"]
                .map(|size| format!("https://art.gametdb.com/{console}/{size}/{region}/{code}.jpg"))
        })
        .collect()
}

/// Console et code à 4 caractères : « IREF » pour Pokémon Version Noire 2.
fn product(rom: &Path, head: &[u8]) -> Option<(&'static str, String)> {
    let (console, at) = match head.get(0x100..0x104) {
        // Carte 3DS, dont le jeu commence à 0x4000, ou jeu 3DS seul. Code : « CTR-P-ECLA ».
        Some(b"NCSD") => ("3ds", 0x4156),
        Some(b"NCCH") => ("3ds", 0x156),
        _ if rom.extension()?.eq_ignore_ascii_case("nds") => ("ds", 0xC),
        _ => return None,
    };
    let code = head.get(at..at + 4)?;
    let valid = code.iter().all(u8::is_ascii_alphanumeric);
    valid.then(|| (console, String::from_utf8_lossy(code).into()))
}

fn online(game: &Found, key: &str, images: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let cover = images.join(format!("nom_{key}_affiche"));
    let hero = images.join(format!("nom_{key}_bandeau"));
    let rom = game.id.strip_prefix("rom:").map(Path::new);
    let has_box = || {
        let urls = rom.map(boxes).unwrap_or_default();
        urls.iter().any(|url| download(url, &cover).is_ok())
    };
    let nothing = images.join(format!("nom_{key}_rien"));
    if !cover.is_file() {
        let age = fs::metadata(&nothing).and_then(|m| m.modified());
        if age.is_ok_and(|at| at.elapsed().is_ok_and(|age| age < RETRY)) {
            return None;
        }
    }
    if !cover.is_file() && !has_box() {
        let name = &game.name;
        let json = |url: String| {
            let path = images.join(format!("nom_{key}_recherche.json"));
            download(&url, &path).ok()?;
            let value = fs::read(&path).ok();
            let _ = fs::remove_file(&path);
            serde_json::from_slice::<Value>(&value?).ok()
        };
        // Réponses reçues de Steam et de Wikipédia : sans elles, rien ne dit que le jeu est introuvable.
        let (answers, broken) = (Cell::new(0), Cell::new(false));
        let answer = |url: String| json(url).inspect(|_| answers.set(answers.get() + 1));
        let sources: [&dyn Fn() -> Option<Urls>; 3] = [
            &|| steam(&answer(steam_url(name))?, key),
            &|| epic(&json(epic_url(name))?),
            &|| wikipedia(&answer(wikipedia_url(name))?, key),
        ];
        let hero_url = sources.iter().find_map(|source| {
            let (cover_url, hero_url) = source()?;
            let saved = download(&cover_url, &cover);
            broken.set(broken.get() || saved.is_err());
            saved.ok().map(|()| hero_url)
        });
        if hero_url.is_none() && answers.get() == 2 && !broken.get() {
            let _ = fs::write(&nothing, "");
        }
        let hero_url = hero_url?;
        if let Some(url) = hero_url {
            let _ = download(&url, &hero);
        }
    }
    Some((cover, Some(hero).filter(|h| h.is_file())))
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b if b.is_ascii_alphanumeric() => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

fn steam_url(name: &str) -> String {
    let query = serde_json::json!({
        "query_name": "gamarium",
        "search_term": name,
        "max_results": 10,
        "context": { "language": "english", "country_code": "US" },
        "data_request": { "include_assets": true },
    });
    format!(
        "https://api.steampowered.com/IStoreQueryService/SearchSuggestions/v1/?input_json={}",
        encode(&query.to_string())
    )
}

fn steam(v: &Value, wanted: &str) -> Option<Urls> {
    let item = v["response"]["store_items"]
        .as_array()?
        .iter()
        .find(|i| i["name"].as_str().is_some_and(|n| key(n) == wanted))?;
    let assets = &item["assets"];
    let url = |kind: &str| {
        let path = assets["asset_url_format"]
            .as_str()?
            .replace("${FILENAME}", assets[kind].as_str()?);
        Some(format!(
            "https://shared.steamstatic.com/store_item_assets/{path}"
        ))
    };
    let cover = url("library_capsule_2x").or_else(|| url("library_capsule"))?;
    Some((cover, url("library_hero")))
}

/// La fiche d'un jeu sur Epic porte son nom en minuscules, avec des tirets.
fn epic_url(name: &str) -> String {
    let name: String = name
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-'))
        .collect();
    let slug: Vec<_> = name.split([' ', '-']).filter(|w| !w.is_empty()).collect();
    format!(
        "https://store-content-ipv4.ak.epicgames.com/api/en-US/content/products/{}",
        slug.join("-")
    )
}

fn epic(v: &Value) -> Option<Urls> {
    let pages = v["pages"].as_array()?;
    let url = |page: &Value, kind: &str| {
        let url = page["data"]["hero"][kind].as_str()?;
        url.starts_with("https://").then(|| url.to_string())
    };
    // Les autres pages sont des éditions ou des extensions.
    let (home, others): (Vec<_>, Vec<_>) = pages.iter().partition(|p| p["type"] == "productHome");
    home.into_iter().chain(others).find_map(|page| {
        Some((
            url(page, "portraitBackgroundImageUrl")?,
            url(page, "backgroundImageUrl"),
        ))
    })
}

fn wikipedia_url(name: &str) -> String {
    format!(
        "https://en.wikipedia.org/w/api.php?action=query&format=json&prop=pageimages&piprop=original\
         &pilicense=any&generator=search&gsrlimit=5&gsrsearch={}",
        encode(&format!("{name} video game"))
    )
}

/// Boîte du jeu, utile surtout pour les consoles. Une image en largeur est un logo : refusée.
/// Les boîtes DS et 3DS sont presque carrées (rapport 1,12).
fn wikipedia(v: &Value, wanted: &str) -> Option<Urls> {
    let page = v["query"]["pages"]
        .as_object()?
        .values()
        .filter(|p| {
            let title = p["title"].as_str().unwrap_or_default();
            let image = &p["original"];
            key(title.split(" (").next().unwrap_or_default()) == wanted
                && image["height"].as_f64() > image["width"].as_f64().map(|w| w / 1.25)
        })
        .min_by_key(|p| p["index"].as_u64())?;
    let url = page["original"]["source"].as_str()?.split('?').next()?;
    (url.starts_with("https://") && !url.ends_with(".svg")).then(|| (url.into(), None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::test_dir;
    use serde_json::json;

    fn game(name: &str, cover: Option<&str>) -> Found {
        Found {
            id: name.into(),
            name: name.into(),
            install_dir: PathBuf::new(),
            launch: Launch::Uri(String::new()),
            cover: cover.map(PathBuf::from),
            hero: None,
            icon: None,
            playtime: None,
            store_played: None,
        }
    }

    fn scan(games: Vec<Found>, owned: Vec<Found>) -> Scan {
        Scan {
            source: String::new(),
            games,
            owned,
            errors: Vec::new(),
        }
    }

    #[test]
    fn cover_comes_from_the_same_game_elsewhere() {
        let mut scans = [
            scan(vec![game("VALORANT", None)], Vec::new()),
            scan(Vec::new(), vec![game("Valorant™", Some("affiche"))]),
        ];
        fill(&mut scans, Path::new("absent"));
        assert_eq!(scans[0].games[0].cover, Some("affiche".into()));
        assert_eq!(scans[0].games[0].icon, Some("affiche".into()));
    }

    #[test]
    fn product_codes() {
        let mut head = vec![0; 0x4160];
        assert_eq!(product(Path::new("a.nds"), &head), None);
        head[0xC..0x10].copy_from_slice(b"IREF");
        let ds = Some(("ds", "IREF".to_string()));
        assert_eq!(product(Path::new("a.NDS"), &head), ds);
        assert_eq!(product(Path::new("a.nsp"), &head), None);
        assert_eq!(product(Path::new("a.nds"), &head[..9]), None);
        head[0x100..0x104].copy_from_slice(b"NCSD");
        head[0x4150..0x415A].copy_from_slice(b"CTR-P-ECLA");
        let ctr = Some(("3ds", "ECLA".to_string()));
        assert_eq!(product(Path::new("a.3ds"), &head), ctr);
        assert!(plain("Écho") < plain("Fable"));
        assert_eq!(
            key("Pokémon Legends: Arceus"),
            key("Pokemon Legends Arceus")
        );
    }

    #[test]
    fn only_the_exact_game_is_accepted() {
        let item = |name: &str, file: &str| {
            json!({ "name": name, "assets": {
                "asset_url_format": "steam/apps/1/${FILENAME}?t=2", "library_capsule": file } })
        };
        let v =
            json!({ "response": { "store_items": [item("Hades II", "b"), item("Hades", "a")] } });
        let url = "https://shared.steamstatic.com/store_item_assets/steam/apps/1/a?t=2";
        assert_eq!(steam(&v, "hades"), Some((url.into(), None)));
        assert_eq!(steam(&v, "had"), None);

        let page = |title: &str, width: u32| {
            json!({ "title": title, "index": 1,
                "original": { "source": "https://w/a.jpg?utm=1", "width": width, "height": 300 } })
        };
        let wiki =
            |page: Value| wikipedia(&json!({ "query": { "pages": { "1": page } } }), "control");
        assert_eq!(
            wiki(page("Control (video game)", 200)),
            Some(("https://w/a.jpg".into(), None))
        );
        assert!(wiki(page("Control", 335)).is_some());
        assert_eq!(wiki(page("Control (video game)", 600)), None);
        assert_eq!(wiki(page("Control 2", 200)), None);
        assert!(epic_url("Tom Clancy's The Division® 2").ends_with("/tom-clancys-the-division-2"));
    }

    #[test]
    fn a_missing_game_is_not_searched_again() {
        let dir = test_dir("introuvable");
        fs::write(dir.join("nom_inconnu_rien"), "").unwrap();
        assert_eq!(online(&game("Inconnu", None), "inconnu", &dir), None);
        fs::write(dir.join("nom_inconnu_affiche"), "").unwrap();
        assert!(online(&game("Inconnu", None), "inconnu", &dir).is_some());
    }

    /// Réseau : `cargo test -- --ignored`
    #[test]
    #[ignore]
    fn online_covers() {
        let dir = test_dir("bannieres");
        let names = [
            "VALORANT",
            "League of Legends",
            "Teamfight Tactics",
            "Legends of Runeterra",
            "Hades",
            "The Sims™ 4",
            "God of War II",
            "Final Fantasy X",
        ];
        let games = names.iter().map(|n| game(n, None)).collect();
        let mut scans = [scan(games, Vec::new())];
        fill(&mut scans, &dir);
        for game in &scans[0].games {
            let cover = game
                .cover
                .as_ref()
                .unwrap_or_else(|| panic!("{}", game.name));
            let image = image::load_from_memory(&fs::read(cover).unwrap()).unwrap();
            println!("{} {}x{}", game.name, image.width(), image.height());
            assert!(image.height() > image.width(), "{}", game.name);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

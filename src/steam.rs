//! Installe les jeux Steam sans montrer Steam. Steam lit la fiche `appmanifest_<jeu>.acf` à son
//! ouverture : une fiche marquée « à télécharger » lance le téléchargement sans rien demander.
//! Méthode non documentée par Valve, vérifiée le 2026-12-24.

use crate::epic::{self, Progress, Step, Stop, time_text};
use crate::library::{self, Launch};
use crate::{session, stores};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const MIB: f64 = 1024.0 * 1024.0;
const TICK: Duration = Duration::from_secs(1);
/// Steam peut se mettre à jour avant de s'ouvrir.
const OPEN_LIMIT: Duration = Duration::from_secs(120);
/// Sans rien écrire pendant ce temps, Steam attend quelque chose.
const STALLED: Duration = Duration::from_secs(45);
/// Une fiche mise de côté : Steam oublie le jeu, mais garde ce qui est déjà téléchargé.
const PARKED: &str = "acf.gamarium";
/// Steam remplace sa fiche en l'écrivant : elle peut manquer un instant.
const GONE: Duration = Duration::from_secs(5);
const FULLY_INSTALLED: u64 = 4;
const UPDATE_REQUIRED: u64 = 2;

/// Fiche d'un jeu à télécharger.
fn manifest(app: &str, name: &str, dir: &str) -> String {
    let safe = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "\"AppState\"\n{{\n\t\"appid\"\t\t\"{app}\"\n\t\"Universe\"\t\t\"1\"\n\t\"name\"\t\t\"{}\"\n\t\"StateFlags\"\t\t\"1026\"\n\t\"installdir\"\t\t\"{}\"\n}}\n",
        safe(name),
        safe(dir)
    )
}

/// Fiche du jeu dans une des bibliothèques, en cours ou mise de côté.
fn find(app: &str, extension: &str) -> Option<PathBuf> {
    let file = format!("steamapps\\appmanifest_{app}.{extension}");
    let mut libraries = stores::steam_libraries().into_iter();
    libraries.find_map(|l| Some(l.join(&file)).filter(|p| p.is_file()))
}

/// Téléchargements mis de côté, avec le dossier où Steam les garde.
pub fn partials() -> Vec<(String, PathBuf)> {
    let libraries = stores::steam_libraries().into_iter();
    libraries
        .flat_map(|l| parked(&l.join("steamapps")))
        .collect()
}

fn parked(steamapps: &Path) -> Vec<(String, PathBuf)> {
    let entry = |file: PathBuf| {
        let name = file.file_name()?.to_str()?;
        let app = name.strip_prefix("appmanifest_")?.strip_suffix(PARKED)?;
        let app = app.strip_suffix('.')?;
        let dir = steamapps.join("downloading").join(app);
        dir.is_dir().then(|| (format!("steam:{app}"), dir))
    };
    let files = fs::read_dir(steamapps).into_iter().flatten().flatten();
    files.filter_map(|f| entry(f.path())).collect()
}

/// Efface un téléchargement mis de côté. Steam l'a oublié : il peut rester ouvert.
pub fn discard(app: &str) -> Result<String, String> {
    let Some(file) = find(app, PARKED) else {
        return Ok(epic::NOT_OURS.into());
    };
    discard_parked(app, &file).map_err(|e| format!("Fichiers de Steam pas tous effacés : {e}"))?;
    Ok(epic::DISCARDED.into())
}

fn discard_parked(app: &str, file: &Path) -> io::Result<()> {
    let steamapps = file.parent().unwrap_or(file);
    let downloading = steamapps.join("downloading");
    let dir = downloading.join(app);
    if dir.is_dir() {
        epic::delete_dir(&dir)?;
    }
    let left = fs::read_dir(&downloading).into_iter().flatten().flatten();
    let ours = format!("state_{app}_");
    for note in left.filter(|f| f.file_name().to_string_lossy().starts_with(&ours)) {
        fs::remove_file(note.path())?;
    }
    let text = fs::read_to_string(file)?;
    if let Some(name) = stores::steam_field(&text, "installdir").filter(|n| !n.is_empty()) {
        // Ne retire qu'un dossier vide : Steam le crée d'avance.
        let _ = fs::remove_dir(steamapps.join("common").join(name));
    }
    // La fiche en dernier : sans elle, on ne saurait plus quoi effacer.
    fs::remove_file(file)
}

/// Remet la fiche mise de côté, sinon en écrit une dans cette bibliothèque.
fn prepare(app: &str, library: &Path) -> Result<PathBuf, String> {
    let error = |e: io::Error| format!("Installation Steam : {e}");
    if let Some(current) = find(app, "acf") {
        return Ok(current);
    }
    if let Some(parked) = find(app, PARKED) {
        let current = parked.with_extension("");
        fs::rename(&parked, &current).map_err(error)?;
        return Ok(current);
    }
    let (name, dir) = stores::steam_install_dir(app)
        .ok_or("Steam ne dit pas où ranger ce jeu : utilise « Installer avec Steam ».")?;
    let file = library.join(format!("steamapps\\appmanifest_{app}.acf"));
    fs::create_dir_all(library.join("steamapps")).map_err(error)?;
    fs::write(&file, manifest(app, &name, &dir)).map_err(error)?;
    Ok(file)
}

/// Ce que dit la fiche. Steam ne l'écrit qu'aux changements d'état, pas pendant le téléchargement.
#[derive(Default)]
struct State {
    flags: u64,
    to_download: f64,
    to_write: f64,
    written: f64,
}

fn read(file: &Path) -> Option<State> {
    let text = fs::read_to_string(file).ok()?;
    let number = |key: &str| stores::steam_field(&text, key)?.parse::<u64>().ok();
    let size = |key: &str| number(key).unwrap_or(0) as f64 / MIB;
    Some(State {
        flags: number("StateFlags")?,
        to_download: size("BytesToDownload"),
        to_write: size("BytesToStage"),
        written: size("BytesStaged"),
    })
}

fn installed(flags: u64) -> bool {
    flags & FULLY_INSTALLED != 0 && flags & UPDATE_REQUIRED == 0
}

/// Avancement mesuré sur ce que Steam écrit sur le disque depuis son ouverture.
/// `before` : Mio déjà écrits à une ouverture précédente.
fn measure(progress: &mut Progress, state: &State, before: f64, written: f64) {
    // Fini seulement quand Steam le dit.
    let share = ((before + written) / state.to_write).clamp(0.0, 0.99);
    progress.total = state.to_download;
    progress.done = state.to_download * share;
}

/// Temps restant au débit d'écriture des dernières secondes.
fn time_left(speeds: &[f32], rest: f64) -> Option<String> {
    let last = &speeds[speeds.len().saturating_sub(10)..];
    let speed = f64::from(last.iter().sum::<f32>()) / last.len() as f64;
    (speed > 0.1).then(|| time_text((rest / speed) as u64))
}

/// Installe dans cette bibliothèque Steam, ou reprend où le téléchargement en était.
pub fn install(
    app: &str,
    library: &Path,
    mut progress: Progress,
    stop: &Stop,
    send: &impl Fn(Step),
) -> Result<(), String> {
    let state = |text: &str| send(Step::State(text.into()));
    state("Préparation…");
    let exe = stores::launcher_exe("Steam").ok_or("Steam est introuvable.")?;
    // Steam ne lit les fiches qu'en s'ouvrant.
    let was_open = session::close_steam("d'installer un jeu")?;
    let open = || {
        library::launch(&Launch::Exe {
            dir: exe.parent().unwrap_or(&exe).into(),
            args: "-silent".into(),
            path: exe.clone(),
        })
    };
    let file = match prepare(app, library) {
        Ok(file) => file,
        Err(e) => {
            if was_open {
                open()?;
            }
            return Err(e);
        }
    };
    let mut before = read(&file).unwrap_or_default().written;
    open()?;

    let name = session::file_name(&exe);
    let mut steam = None;
    let mut last = [0.0; 3];
    let (mut seen, mut moved, mut tick) = (Instant::now(), Instant::now(), Instant::now());
    let mut listed = Instant::now();
    loop {
        thread::sleep(TICK);
        let now = read(&file);
        if now.as_ref().is_some_and(|s| installed(s.flags)) {
            break;
        }
        if stop.asked() {
            // Un jeu Steam ouvert empêche l'arrêt : le téléchargement continue.
            if let Err(e) = session::close_steam("d'arrêter le téléchargement") {
                stop.refuse();
                send(Step::Refused(e));
                continue;
            }
            // Fini pendant la fermeture : il n'y a plus rien à mettre de côté.
            if !read(&file).is_some_and(|s| installed(s.flags)) {
                let parked = file.with_extension(PARKED);
                fs::rename(&file, parked).map_err(|e| format!("Pause de Steam : {e}"))?;
            }
            return if was_open { open() } else { Ok(()) };
        }
        let Some(now) = now else {
            if listed.elapsed() < GONE {
                continue;
            }
            return Err("Steam a retiré ce jeu : vérifie qu'il est bien sur ton compte.".into());
        };
        listed = Instant::now();
        let Some((id, io)) = session::steam_io(&name) else {
            if seen.elapsed() > OPEN_LIMIT {
                let text =
                    "Steam s'est fermé. Relance l'installation : elle reprendra où elle en était.";
                return Err(text.into());
            }
            continue;
        };
        let io = io.map(|bytes| bytes as f64 / MIB);
        if steam != Some(id) {
            // Steam s'est rouvert : ses compteurs repartent de zéro.
            if steam.is_some() {
                before = now.written;
            }
            (steam, last, tick) = (Some(id), io, Instant::now());
            moved = tick;
        }
        seen = Instant::now();
        if now.to_write == 0.0 {
            if moved.elapsed() > STALLED {
                state("Steam attend : ouvre-le pour voir pourquoi");
            }
            continue;
        }
        let seconds = tick.elapsed().as_secs_f64().max(0.1);
        tick = Instant::now();
        let [read, written, received] =
            std::array::from_fn(|i| (io[i] - last[i]).max(0.0) / seconds);
        last = io;
        if written > 0.5 {
            moved = tick;
        } else if moved.elapsed() > STALLED {
            state("Steam attend : ouvre-le pour voir pourquoi");
            continue;
        }
        measure(&mut progress, &now, before, io[1]);
        progress.tick([received, read, written]);
        let rest = now.to_write - before - io[1];
        progress.left = time_left(&progress.speeds[2], rest.max(0.0));
        send(Step::Progress(progress.clone()));
    }
    if !was_open {
        // Échec sans gravité : Steam reste ouvert.
        let _ = session::close_steam("de finir l'installation");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_reads_manifests() {
        let file = library::test_dir("steam_install").join("appmanifest_1.acf");
        fs::write(&file, manifest("1", "Un \"jeu\"", "Un jeu")).unwrap();
        let state = read(&file).unwrap();
        assert_eq!((state.flags, state.to_write), (1026, 0.0));
        assert!(!installed(state.flags) && installed(4) && !installed(6));
        let parked = file.with_extension(PARKED);
        assert!(parked.ends_with("appmanifest_1.acf.gamarium"));
        assert_eq!(parked.with_extension(""), file);
    }

    #[test]
    fn discards_only_the_parked_game() {
        let steamapps = library::test_dir("steam_discard");
        for app in ["1", "2"] {
            fs::create_dir_all(steamapps.join("downloading").join(app)).unwrap();
        }
        let file = steamapps.join("appmanifest_1.acf.gamarium");
        fs::write(&file, manifest("1", "Un jeu", "Un jeu")).unwrap();
        fs::write(steamapps.join("appmanifest_2.acf"), "").unwrap();
        let empty = steamapps.join("common\\Un jeu");
        fs::create_dir_all(&empty).unwrap();
        for note in ["state_1_10.patch", "state_12_13.patch"] {
            fs::write(steamapps.join("downloading").join(note), "").unwrap();
        }
        let dir = steamapps.join("downloading\\1");
        assert_eq!(parked(&steamapps), [("steam:1".into(), dir.clone())]);
        discard_parked("1", &file).unwrap();
        assert!(!file.exists() && !dir.exists() && !empty.exists());
        assert!(!steamapps.join("downloading\\state_1_10.patch").exists());
        assert!(steamapps.join("downloading\\state_12_13.patch").exists());
        assert!(steamapps.join("downloading\\2").is_dir());
        assert!(steamapps.join("appmanifest_2.acf").is_file());
    }

    #[test]
    fn measures_what_steam_writes() {
        let state = State {
            to_download: 100.0,
            to_write: 200.0,
            ..Default::default()
        };
        let mut progress = Progress::default();
        measure(&mut progress, &state, 50.0, 50.0);
        assert_eq!((progress.done, progress.total), (50.0, 100.0));
        // Steam écrit aussi autre chose : jamais 100 % avant la fin.
        measure(&mut progress, &state, 50.0, 500.0);
        assert_eq!(progress.done, 99.0);
        assert_eq!(time_left(&[2.0, 2.0], 600.0).unwrap(), "6 min restantes");
        assert_eq!(time_left(&[0.0], 600.0), None);
    }
}

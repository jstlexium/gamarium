//! Installe les jeux Riot par l'adresse locale du client Riot, ouvert caché : les mêmes demandes
//! que son bouton « Installer ». Non documenté par Riot, vérifié le 2026-12-24.

use crate::epic::{self, Progress, Step, Stop, time_text};
use crate::library::{self, Launch};
use crate::{session, stores};
use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const MIB: f64 = 1024.0 * 1024.0;
const TICK: Duration = Duration::from_secs(1);
const OPEN_LIMIT: Duration = Duration::from_secs(90);
/// Le client met un instant à commencer après la demande.
const START_LIMIT: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq)]
enum State {
    /// Le client cherche encore où en est le jeu.
    Unknown,
    Missing,
    Downloading,
    /// Composants de Windows ou anti-triche.
    Extras,
    Paused,
    Done,
    Failed(String),
}

fn state(answer: &Value) -> State {
    let error = &answer["error"];
    if !error.is_null() {
        let text = ["message", "code", "errorCode"];
        let text = text.iter().find_map(|k| error[k].as_str());
        return State::Failed(text.map_or_else(|| error.to_string(), String::from));
    }
    match answer["state"].as_str().unwrap_or_default() {
        "NotInstalled" | "OutOfDate" | "NeedsRepair" => State::Missing,
        "Updating" | "Repairing" => State::Downloading,
        "DependencyUpdate" => State::Extras,
        "Paused" => State::Paused,
        "UpToDate" => State::Done,
        "StatusError" => State::Failed("le client Riot signale une erreur".into()),
        _ => State::Unknown,
    }
}

/// Mio reçus et écrits.
fn sizes(answer: &Value) -> [f64; 2] {
    ["totalBytesDownloaded", "totalBytesWritten"]
        .map(|key| answer["progress"][key].as_f64().unwrap_or(0.0) / MIB)
}

/// `seconds` : temps depuis `last`. Rend faux tant que Riot n'a pas donné la taille du jeu.
fn read(progress: &mut Progress, answer: &Value, last: [f64; 2], seconds: f64) -> bool {
    let now = sizes(answer);
    let answer = &answer["progress"];
    let size = answer["totalBytesToDownload"].as_f64().unwrap_or(0.0) / MIB;
    if size <= 0.0 {
        return false;
    }
    // Après une reprise, Riot ne compte que le reste.
    progress.total = progress.total.max(size);
    progress.done = (progress.total - size + now[0]).min(progress.total);
    // Riot ne change ses chiffres que toutes les deux secondes : entre deux, même débit.
    let same = |i: usize| f64::from(progress.speeds[i].last().copied().unwrap_or(0.0));
    let [received, written] = match now == last {
        true => [same(0), same(2)],
        false => std::array::from_fn(|i| (now[i] - last[i]).max(0.0) / seconds),
    };
    progress.tick([received, 0.0, written]);
    let left = answer["totalTimeRemainingMs"].as_u64().filter(|&ms| ms > 0);
    progress.left = left.map(|ms| time_text(ms / 1000));
    true
}

/// Dossier du jeu dans `base`, d'après la réponse de Riot à la demande d'installation.
fn game_dir(answer: &str, base: &Path) -> Option<PathBuf> {
    let answer = serde_json::from_str::<Value>(answer).ok()?;
    let path = answer.as_array()?.iter().find_map(|j| j["path"].as_str())?;
    match Path::new(path)
        .strip_prefix(base)
        .ok()?
        .components()
        .next()?
    {
        Component::Normal(folder) => Some(base.join(folder)),
        _ => None,
    }
}

/// Ce que contient ce dossier avant l'installation.
fn folders(dir: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        files => files?.map(|f| Ok(f?.path())).collect(),
    }
}

fn note(id: &str) -> Option<PathBuf> {
    Some(epic::notes("riot")?.join(format!("{id}.txt")))
}

fn write_note(note: &Path, dir: &Path) -> io::Result<()> {
    fs::create_dir_all(note.parent().unwrap_or(note))?;
    fs::write(note, dir.to_str().ok_or(io::ErrorKind::InvalidFilename)?)
}

/// Ce que Riot note sur un jeu.
fn about(id: &str) -> PathBuf {
    let data = std::env::var_os("ProgramData").unwrap_or("C:\\ProgramData".into());
    Path::new(&data).join("Riot Games\\Metadata").join(id)
}

/// Dossier créé par Gamarium pour un jeu pas encore complet.
pub fn unfinished(id: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(fs::read_to_string(note(id)?).ok()?);
    // Riot écrit ce fichier quand le jeu est complet : il a pu être fini depuis son client.
    let complete = about(id).join(format!("{id}.ok")).exists();
    (dir.is_dir() && !complete).then_some(dir)
}

/// Efface une installation arrêtée avant la fin, si Gamarium a créé son dossier.
pub fn discard(id: &str) -> Result<String, String> {
    let Some(dir) = unfinished(id) else {
        return Ok(epic::NOT_OURS.into());
    };
    // Ouvert, le client croirait le jeu encore là et refuserait de le réinstaller.
    if session::riot_open() {
        return Err("Quitte le client Riot (icône près de l'horloge), puis réessaie.".into());
    }
    let error = |e| format!("Fichiers pas tous effacés dans {} : {e}", dir.display());
    let about = about(id);
    if about.is_dir() {
        epic::delete_dir(&about).map_err(error)?;
    }
    epic::delete_dir(&dir).map_err(error)?;
    stores::forget_riot(id);
    note(id).map(fs::remove_file);
    Ok(epic::DISCARDED.into())
}

/// `id` : « bacon.live », produit et version.
pub fn install(
    id: &str,
    dir: &Path,
    mut progress: Progress,
    stop: &Stop,
    send: &impl Fn(Step),
) -> Result<(), String> {
    let say = |text: &str| send(Step::State(text.into()));
    say("Préparation…");
    let riot = stores::riot_dir().ok_or("Le client Riot est introuvable.")?;
    let (product, patchline) = id.split_once('.').ok_or("Jeu Riot inconnu.")?;
    let game = format!("products/{product}/patchlines/{patchline}");
    let states = format!("/patch-proxy/v2/patch-states/{game}");
    let ask = || {
        let (code, text) = session::riot_request(&riot, "GET", &states, "")?;
        let answer = (code == 200).then(|| serde_json::from_str::<Value>(&text).ok());
        answer.flatten()
    };

    let was_open = session::riot_open();
    if !was_open {
        let exe = stores::launcher_exe("Riot").ok_or("Le client Riot est introuvable.")?;
        library::launch(&Launch::Exe {
            dir: exe.parent().unwrap_or(&exe).into(),
            args: "--headless".into(),
            path: exe,
        })?;
    }
    let result = (|| {
        let opened = Instant::now();
        let first = loop {
            if stop.asked() {
                return Ok(());
            }
            match ask().map(|answer| state(&answer)) {
                Some(state) if state != State::Unknown => break state,
                _ if opened.elapsed() > OPEN_LIMIT => {
                    return Err("Le client Riot ne répond pas : ouvre-le, puis réessaie.".into());
                }
                _ => thread::sleep(TICK),
            }
        };
        if first == State::Done {
            return Ok(());
        }
        let body = match first {
            // Déjà commencé : Riot connaît le dossier.
            State::Paused => json!({}),
            _ => json!({
                "createShortcut": false,
                "installPath": dir.to_string_lossy().replace('\\', "/"),
            }),
        };
        let install = format!("/patch-proxy/v2/priority-patch/{game}");
        let there = folders(dir);
        let asked = Instant::now();
        let answer = loop {
            let answer = session::riot_request(&riot, "PUT", &install, &body.to_string());
            // Juste après son ouverture, le client verrouille lui-même le jeu un instant.
            let locked = |(code, text): &(u16, String)| *code >= 400 && text.contains("lock");
            if !answer.as_ref().is_some_and(locked) || asked.elapsed() > START_LIMIT {
                break answer;
            }
            if stop.asked() {
                return Ok(());
            }
            thread::sleep(TICK);
        };
        match answer {
            Some((200..=299, text)) => {
                // Un dossier déjà là peut contenir autre chose : jamais noté, donc jamais effacé.
                let new = game_dir(&text, dir).filter(|d| {
                    let same = |t: &PathBuf| t.as_os_str().eq_ignore_ascii_case(d);
                    there.as_ref().is_ok_and(|there| !there.iter().any(same))
                });
                if let (Some(note), Some(dir)) = (note(id), new) {
                    // Sans note, l'installation marche : seul l'effacement ne sera pas proposé.
                    let _ = write_note(&note, &dir);
                }
            }
            answer => {
                let text = answer.and_then(|(_, text)| serde_json::from_str::<Value>(&text).ok());
                let text = text.and_then(|v| v["message"].as_str().map(String::from));
                let text = text.unwrap_or("installation refusée".into());
                return Err(format!("Riot : {text}"));
            }
        }
        let asked = Instant::now();
        let mut last: Option<([f64; 2], Instant)> = None;
        let mut heard = Instant::now();
        loop {
            thread::sleep(TICK);
            if stop.asked() {
                let jobs = format!("/patch-proxy/v2/patch-jobs/{game}");
                session::riot_request(&riot, "DELETE", &jobs, "");
                return Ok(());
            }
            let Some(answer) = ask() else {
                if heard.elapsed() > START_LIMIT {
                    let text = "Le client Riot s'est fermé. Relance l'installation pour reprendre.";
                    return Err(text.into());
                }
                continue;
            };
            heard = Instant::now();
            match state(&answer) {
                State::Done => {
                    note(id).map(fs::remove_file);
                    return Ok(());
                }
                State::Failed(e) => return Err(format!("Riot : {e}")),
                State::Missing | State::Paused if asked.elapsed() > START_LIMIT => {
                    return Err("Riot a arrêté l'installation : ouvre son client.".into());
                }
                State::Extras => say("Composants du jeu…"),
                State::Downloading => {
                    let now = sizes(&answer);
                    // Une reprise compte déjà ce qui est là : ce n'est pas du débit.
                    let (before, at) = *last.get_or_insert((now, Instant::now()));
                    let seconds = at.elapsed().as_secs_f64().max(0.1);
                    if read(&mut progress, &answer, before, seconds) {
                        send(Step::Progress(progress.clone()));
                    }
                    if now != before {
                        last = Some((now, Instant::now()));
                    }
                }
                _ => {}
            }
        }
    })();
    if !was_open {
        // Échec sans gravité : le client reste ouvert, caché.
        let _ = session::close_riot(&riot);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_game_folder() {
        let base = Path::new("C:\\Riot Games");
        let of = |path: &str| game_dir(&json!([{ "path": path }]).to_string(), base);
        assert_eq!(of("C:/Riot Games/LoR/live/Game"), Some(base.join("LoR")));
        for path in ["C:/Riot Games", "C:/Riot Games/../Windows", "D:/LoR", ""] {
            assert_eq!(of(path), None, "{path}");
        }
    }

    #[test]
    fn reads_riot_answers() {
        let answer = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        let of = |text: &str| state(&answer(text));
        assert_eq!(of(r#"{"error":null,"state":"UpToDate"}"#), State::Done);
        assert_eq!(of(r#"{"state":"CheckingForUpdate"}"#), State::Unknown);
        let failed = of(r#"{"error":{"message":"disque plein"},"state":"Updating"}"#);
        assert_eq!(failed, State::Failed("disque plein".into()));

        // Relevé réel de Legends of Runeterra, tailles arrondies.
        let answer = answer(
            r#"{"error":null,"state":"Updating","progress":{"totalBytesToDownload":209715200,
            "totalBytesDownloaded":104857600,"totalBytesWritten":41943040,"totalTimeRemainingMs":4000}}"#,
        );
        let mut progress = Progress::default();
        assert!(read(&mut progress, &answer, [50.0, 0.0], 2.0));
        assert!(read(&mut progress, &answer, sizes(&answer), 1.0));
        assert_eq!((progress.done, progress.total), (100.0, 200.0));
        assert_eq!(
            progress.speeds,
            [vec![25.0; 2], vec![0.0; 2], vec![20.0; 2]]
        );
        assert_eq!(progress.left.unwrap(), "moins d'une minute");
        let mut resumed = Progress::default();
        resumed.total = 300.0;
        read(&mut resumed, &answer, sizes(&answer), 1.0);
        assert_eq!((resumed.done, resumed.total), (200.0, 300.0));
        let empty = json!({ "progress": {} });
        assert!(!read(&mut Progress::default(), &empty, [0.0; 2], 1.0));
    }
}

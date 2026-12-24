//! Manette vers clavier et souris, pour les jeux PC : chaque bouton choisi enfonce une touche.

use crate::{pad, session};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEINPUT, MapVirtualKeyW, SendInput,
};

/// Touches d'un jeu. Vide : la manette n'est pas touchée.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PadKeys {
    /// Entrée de la manette, dans l'ordre de `pad::held`, et code Windows de la touche.
    pub keys: BTreeMap<usize, u16>,
    /// Stick gauche, stick droit : déplace la souris.
    pub mouse: [bool; 2],
}

impl PadKeys {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Donner une touche à un sens du stick l'enlève de la souris.
    pub fn set(&mut self, input: usize, key: u16) {
        self.clear(input);
        self.keys.insert(input, key);
    }

    pub fn clear(&mut self, input: usize) {
        self.keys.remove(&input);
        if let Some(stick) = stick(input) {
            self.mouse[stick] = false;
        }
    }

    fn wanted(&self, held: u32) -> BTreeSet<u16> {
        let on = self.keys.iter().filter(|(pad, _)| held >> **pad & 1 == 1);
        on.map(|(_, key)| *key).collect()
    }
}

/// Stick dont cette entrée est un des quatre sens.
pub fn stick(input: usize) -> Option<usize> {
    (input >= 16).then(|| (input - 16) / 4)
}

/// Dossier du jeu en cours et ses touches.
static ACTIVE: Mutex<Option<(PathBuf, PadKeys)>> = Mutex::new(None);

/// Partie à suivre. `None` : aucune, tout est relâché.
pub fn follow(game: Option<(PathBuf, PadKeys)>) {
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = game;
}

/// Pixels par seconde, stick poussé à fond.
const MOUSE_SPEED: f32 = 1500.0;
const DEAD_ZONE: f32 = 0.2;

pub fn listen() {
    thread::spawn(|| {
        let mut down = BTreeSet::new();
        let mut rest = [0.0; 2];
        let mut checked = None::<Instant>;
        let mut front = false;
        let mut last = Instant::now();
        let mut slot = 0;
        loop {
            let game = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let game = game.filter(|(_, keys)| !keys.is_empty());
            // Hors du jeu, une touche envoyée irait dans une autre fenêtre.
            if checked.is_none_or(|t| t.elapsed() > Duration::from_millis(100)) {
                checked = Some(Instant::now());
                front = game.as_ref().is_some_and(|(root, _)| {
                    // Même forme que `program_path`.
                    let root = std::fs::canonicalize(root);
                    let program = session::program_path(pad::front_process());
                    root.is_ok_and(|root| program.is_some_and(|p| p.starts_with(root)))
                });
            }
            let read = if front { pad::read(&mut slot) } else { None };
            let wanted = match (&game, read) {
                (Some((_, keys)), Some((held, _))) => keys.wanted(held),
                _ => BTreeSet::new(),
            };
            for key in down.difference(&wanted) {
                send(*key, false);
            }
            for key in wanted.difference(&down) {
                send(*key, true);
            }
            down = wanted;
            let step = last.elapsed().as_secs_f32().min(0.05);
            last = Instant::now();
            let (Some((_, keys)), Some((_, sticks))) = (game, read) else {
                // Interroger une prise vide est lent.
                thread::sleep(Duration::from_millis(if front { 1000 } else { 100 }));
                continue;
            };
            move_mouse(sticks, keys.mouse, &mut rest, step);
            thread::sleep(Duration::from_millis(4));
        }
    });
}

fn move_mouse(sticks: [[f32; 2]; 2], on: [bool; 2], rest: &mut [f32; 2], step: f32) {
    for (stick, _) in sticks.into_iter().zip(on).filter(|(_, on)| *on) {
        let [x, y] = speed(stick);
        // Les fractions de pixel sont gardées : un mouvement lent reste possible.
        rest[0] += x * step;
        rest[1] -= y * step;
    }
    let [x, y] = rest.map(|v| v.trunc());
    if [x, y] != [0.0; 2] {
        rest[0] -= x;
        rest[1] -= y;
        send_mouse(MOUSEEVENTF_MOVE, x as i32, y as i32);
    }
}

/// Vitesse de la souris pour une position de stick, plus fine près du centre.
fn speed([x, y]: [f32; 2]) -> [f32; 2] {
    let length = x.hypot(y);
    if length < DEAD_ZONE {
        return [0.0; 2];
    }
    let push = ((length.min(1.0) - DEAD_ZONE) / (1.0 - DEAD_ZONE)).powi(2);
    [x, y].map(|v| v / length * push * MOUSE_SPEED)
}

fn send(key: u16, down: bool) {
    let button = match key {
        1 => Some([MOUSEEVENTF_LEFTUP, MOUSEEVENTF_LEFTDOWN]),
        2 => Some([MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_RIGHTDOWN]),
        4 => Some([MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MIDDLEDOWN]),
        _ => None,
    };
    if let Some(flags) = button {
        return send_mouse(flags[down as usize], 0, 0);
    }
    // Beaucoup de jeux lisent la place de la touche et ignorent son code Windows.
    // Flèches, bloc au-dessus, « / » du pavé, Windows, Ctrl et Alt de droite.
    let far = matches!(key, 0x21..=0x28 | 0x2D | 0x2E | 0x5B..=0x5D | 0x6F | 0xA3 | 0xA5);
    let mut flags = KEYEVENTF_SCANCODE;
    if far {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    // SAFETY: simple lecture de la table du clavier.
    let scan = unsafe { MapVirtualKeyW(key.into(), MAPVK_VK_TO_VSC) } as u16;
    let ki = KEYBDINPUT {
        wVk: 0,
        wScan: scan,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    };
    send_input(INPUT_KEYBOARD, INPUT_0 { ki });
}

fn send_mouse(flags: u32, dx: i32, dy: i32) {
    let mi = MOUSEINPUT {
        dx,
        dy,
        mouseData: 0,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    };
    send_input(INPUT_MOUSE, INPUT_0 { mi });
}

fn send_input(kind: u32, content: INPUT_0) {
    let input = INPUT {
        r#type: kind,
        Anonymous: content,
    };
    // SAFETY: une seule structure complète, de la taille annoncée.
    unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Game;

    #[test]
    fn two_buttons_can_share_a_key() {
        let keys = PadKeys {
            keys: BTreeMap::from([(0, 0x20), (3, 0x20), (15, 1)]),
            ..Default::default()
        };
        assert_eq!(keys.wanted(0), BTreeSet::new());
        assert_eq!(keys.wanted(1 | 1 << 3), BTreeSet::from([0x20]));
        // Relâcher l'un des deux garde la touche enfoncée.
        assert_eq!(keys.wanted(1 << 3 | 1 << 15), BTreeSet::from([1, 0x20]));
        assert_eq!(keys.wanted(1 << 7), BTreeSet::new());
    }

    #[test]
    fn stick_speed() {
        assert_eq!(speed([0.1, 0.1]), [0.0; 2]);
        assert_eq!(speed([1.0, 0.0]), [MOUSE_SPEED, 0.0]);
        let [half, _] = speed([0.6, 0.0]);
        assert!(half > 0.0 && half < MOUSE_SPEED / 2.0);
    }

    #[test]
    fn saved_with_the_game() {
        let keys = PadKeys {
            keys: BTreeMap::from([(2, 0x45)]),
            mouse: [false, true],
        };
        let old = r#"{"id":"x","name":"x","install_dir":"","launch":{"Uri":"x"},"cover":null,
            "hero":null,"icon":null,"source":"s","installed":true}"#;
        let mut game: Game = serde_json::from_str(old).unwrap();
        assert!(game.pad_keys.is_empty());
        assert!(!serde_json::to_string(&game).unwrap().contains("pad_keys"));
        game.pad_keys = keys.clone();
        let text = serde_json::to_string(&game).unwrap();
        assert_eq!(serde_json::from_str::<Game>(&text).unwrap().pad_keys, keys);
    }
}

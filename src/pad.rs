//! Manette Xbox : chaque bouton devient une touche du clavier.
// shortcut: XInput seulement ; passer à une bibliothèque comme gilrs pour les manettes PlayStation
// branchées sans Steam ni DS4Windows.

use eframe::egui::{Context, Key};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::XboxController::{
    XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT,
    XINPUT_GAMEPAD_DPAD_RIGHT, XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_START, XINPUT_STATE,
    XInputGetState,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

const KEYS: [(u16, Key); 7] = [
    (XINPUT_GAMEPAD_DPAD_UP, Key::ArrowUp),
    (XINPUT_GAMEPAD_DPAD_DOWN, Key::ArrowDown),
    (XINPUT_GAMEPAD_DPAD_LEFT, Key::ArrowLeft),
    (XINPUT_GAMEPAD_DPAD_RIGHT, Key::ArrowRight),
    (XINPUT_GAMEPAD_A, Key::Enter),
    (XINPUT_GAMEPAD_B, Key::Escape),
    (XINPUT_GAMEPAD_START, Key::F11),
];
const DIRECTIONS: u16 = XINPUT_GAMEPAD_DPAD_UP
    | XINPUT_GAMEPAD_DPAD_DOWN
    | XINPUT_GAMEPAD_DPAD_LEFT
    | XINPUT_GAMEPAD_DPAD_RIGHT;
const STICK: i16 = 16_000;

pub fn listen(ctx: Context) -> Receiver<Key> {
    let (sender, receiver) = channel();
    thread::spawn(move || {
        let mut held = u16::MAX;
        let mut repeat = Instant::now();
        loop {
            // Pendant une partie, la manette est au jeu.
            if !in_front() {
                held = u16::MAX;
                thread::sleep(Duration::from_millis(250));
                continue;
            }
            // Interroger une prise vide est lent : on attend plus longtemps.
            let Some(buttons) = buttons() else {
                thread::sleep(Duration::from_secs(1));
                continue;
            };
            let now = Instant::now();
            let mut pressed = buttons & !held;
            if pressed & DIRECTIONS != 0 {
                repeat = now + Duration::from_millis(400);
            } else if buttons & DIRECTIONS != 0 && held != u16::MAX && now >= repeat {
                pressed |= buttons & DIRECTIONS;
                repeat = now + Duration::from_millis(120);
            }
            held = buttons;
            for (button, key) in KEYS {
                if pressed & button != 0 && sender.send(key).is_err() {
                    return;
                }
            }
            if pressed != 0 {
                ctx.request_repaint();
            }
            thread::sleep(Duration::from_millis(16));
        }
    });
    receiver
}

fn in_front() -> bool {
    let mut process = 0;
    // SAFETY: une fenêtre nulle ou fermée entre-temps laisse `process` à zéro.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    process == std::process::id()
}

/// Boutons enfoncés sur toutes les manettes, le stick gauche compté comme la croix.
/// `None` : aucune manette.
fn buttons() -> Option<u16> {
    let pads = (0..4).filter_map(|slot| {
        // SAFETY: structure de nombres, remplie par XInput quand le code vaut zéro.
        let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };
        (unsafe { XInputGetState(slot, &mut state) } == 0).then_some(state.Gamepad)
    });
    pads.map(|pad| pad.wButtons | stick(pad.sThumbLX, pad.sThumbLY))
        .reduce(|a, b| a | b)
}

fn stick(x: i16, y: i16) -> u16 {
    let on = |active: bool, button: u16| if active { button } else { 0 };
    on(y > STICK, XINPUT_GAMEPAD_DPAD_UP)
        | on(y < -STICK, XINPUT_GAMEPAD_DPAD_DOWN)
        | on(x < -STICK, XINPUT_GAMEPAD_DPAD_LEFT)
        | on(x > STICK, XINPUT_GAMEPAD_DPAD_RIGHT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stick_acts_like_the_cross() {
        assert_eq!(stick(3000, -3000), 0);
        assert_eq!(stick(0, i16::MIN), XINPUT_GAMEPAD_DPAD_DOWN);
        let corner = XINPUT_GAMEPAD_DPAD_UP | XINPUT_GAMEPAD_DPAD_RIGHT;
        assert_eq!(stick(i16::MAX, i16::MAX), corner);
    }
}

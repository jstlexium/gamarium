//! Touches des émulateurs : clavier, souris et manette, changées directement dans leur fichier.

use crate::library::Emulator;
use crate::pad;
use crate::tuning::{self, find, put};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MAPVK_VK_TO_CHAR, MAPVK_VK_TO_VSC, MAPVK_VSC_TO_VK, MapVirtualKeyW,
};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    MelonDs,
    Azahar,
    Ryujinx,
    Dolphin,
    Pcsx2,
    DuckStation,
    Ppsspp,
}
use Kind::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Input {
    /// Touche ou bouton de souris, par son code Windows.
    Key(u16),
    /// Bouton de manette, par sa place dans `PADS`.
    Pad(usize),
}

/// Ce qui est réglé pour un bouton de la console, au clavier ou à la manette.
#[derive(Clone, PartialEq, Debug)]
pub enum Slot {
    Empty,
    Is(Input),
    /// Réglage fait dans l'émulateur, que Gamarium ne sait pas nommer.
    Other(String),
}

/// Un bouton de la console.
pub struct Control {
    pub label: &'static str,
    /// Nom dans le fichier. Une barre oblique sépare le groupe du bouton.
    key: &'static str,
    /// Bouton placé au même endroit sur une manette Xbox, et réglage par défaut.
    pad: usize,
}

const fn c(label: &'static str, key: &'static str, pad: usize) -> Control {
    Control { label, key, pad }
}

/// Boutons d'une manette Xbox, dans l'ordre de `pad::held` : nom affiché, puis nom dans melonDS,
/// Azahar, Ryujinx, Dolphin, PCSX2, DuckStation et PPSSPP. Vide : non pris en charge.
/// melonDS lit la manette brute : ses gâchettes et son stick droit changent de numéro selon le
/// modèle, ils sont laissés à l'émulateur.
#[rustfmt::skip]
const PADS: [[&str; 8]; 24] = [
    ["A", "0", "button:0", "A", "Button A", "FaceSouth", "A", "96"],
    ["B", "1", "button:1", "B", "Button B", "FaceEast", "B", "97"],
    ["X", "2", "button:2", "X", "Button X", "FaceWest", "X", "99"],
    ["Y", "3", "button:3", "Y", "Button Y", "FaceNorth", "Y", "100"],
    ["Back", "6", "button:4", "Back", "Back", "Back", "Back", "109"],
    ["Start", "7", "button:6", "Start", "Start", "Start", "Start", "108"],
    ["Clic stick gauche", "8", "button:7", "LeftStick", "Thumb L", "LeftStick", "LeftStick", "106"],
    ["Clic stick droit", "9", "button:8", "RightStick", "Thumb R", "RightStick", "RightStick", "107"],
    ["LB", "4", "button:9", "LeftShoulder", "Shoulder L", "LeftShoulder", "LeftShoulder", "102"],
    ["RB", "5", "button:10", "RightShoulder", "Shoulder R", "RightShoulder", "RightShoulder", "103"],
    ["Direction haut", "257", "button:11", "DpadUp", "Pad N", "DPadUp", "DPadUp", "19"],
    ["Direction bas", "260", "button:12", "DpadDown", "Pad S", "DPadDown", "DPadDown", "20"],
    ["Direction gauche", "264", "button:13", "DpadLeft", "Pad W", "DPadLeft", "DPadLeft", "21"],
    ["Direction droite", "258", "button:14", "DpadRight", "Pad E", "DPadRight", "DPadRight", "22"],
    ["LT", "", "axis:4,direction:+", "LeftTrigger", "Trigger L", "+LeftTrigger", "+LeftTrigger", "4034"],
    ["RT", "", "axis:5,direction:+", "RightTrigger", "Trigger R", "+RightTrigger", "+RightTrigger", "4036"],
    ["Stick gauche haut", "17956863", "axis:1,direction:-", "", "Left Y+", "-LeftY", "-LeftY", "4002"],
    ["Stick gauche bas", "16908287", "axis:1,direction:+", "", "Left Y-", "+LeftY", "+LeftY", "4003"],
    ["Stick gauche à gauche", "1179647", "axis:0,direction:-", "", "Left X-", "-LeftX", "-LeftX", "4001"],
    ["Stick gauche à droite", "131071", "axis:0,direction:+", "", "Left X+", "+LeftX", "+LeftX", "4000"],
    ["Stick droit haut", "", "axis:3,direction:-", "", "Right Y+", "-RightY", "-RightY", "4028"],
    ["Stick droit bas", "", "axis:3,direction:+", "", "Right Y-", "+RightY", "+RightY", "4029"],
    ["Stick droit à gauche", "", "axis:2,direction:-", "", "Right X-", "-RightX", "-RightX", "4023"],
    ["Stick droit à droite", "", "axis:2,direction:+", "", "Right X+", "+RightX", "+RightX", "4022"],
];
const SOUTH: usize = 0;
const EAST: usize = 1;
const WEST: usize = 2;
const NORTH: usize = 3;
const BACK: usize = 4;
const START: usize = 5;
const L3: usize = 6;
const R3: usize = 7;
const LB: usize = 8;
const RB: usize = 9;
const UP: usize = 10;
const DOWN: usize = 11;
const LEFT: usize = 12;
const RIGHT: usize = 13;
const LT: usize = 14;
const RT: usize = 15;
/// Premier des huit sens de stick : haut, bas, gauche, droite, à gauche puis à droite.
const STICKS: usize = 16;

const NDS: &[Control] = &[
    c("A", "A", EAST),
    c("B", "B", SOUTH),
    c("X", "X", NORTH),
    c("Y", "Y", WEST),
    c("L", "L", LB),
    c("R", "R", RB),
    c("Start", "Start", START),
    c("Select", "Select", BACK),
    c("Haut", "Up", UP),
    c("Bas", "Down", DOWN),
    c("Gauche", "Left", LEFT),
    c("Droite", "Right", RIGHT),
];

const N3DS: &[Control] = &[
    c("A", "button_a", EAST),
    c("B", "button_b", SOUTH),
    c("X", "button_x", NORTH),
    c("Y", "button_y", WEST),
    c("L", "button_l", LB),
    c("R", "button_r", RB),
    c("ZL", "button_zl", LT),
    c("ZR", "button_zr", RT),
    c("Start", "button_start", START),
    c("Select", "button_select", BACK),
    c("Haut", "button_up", UP),
    c("Bas", "button_down", DOWN),
    c("Gauche", "button_left", LEFT),
    c("Droite", "button_right", RIGHT),
    c("Stick haut", "circle_pad/up", STICKS),
    c("Stick bas", "circle_pad/down", STICKS + 1),
    c("Stick gauche", "circle_pad/left", STICKS + 2),
    c("Stick droite", "circle_pad/right", STICKS + 3),
    c("Stick C haut", "c_stick/up", STICKS + 4),
    c("Stick C bas", "c_stick/down", STICKS + 5),
    c("Stick C gauche", "c_stick/left", STICKS + 6),
    c("Stick C droite", "c_stick/right", STICKS + 7),
];

const SWITCH: &[Control] = &[
    c("A", "right_joycon/button_a", EAST),
    c("B", "right_joycon/button_b", SOUTH),
    c("X", "right_joycon/button_x", NORTH),
    c("Y", "right_joycon/button_y", WEST),
    c("L", "left_joycon/button_l", LB),
    c("R", "right_joycon/button_r", RB),
    c("ZL", "left_joycon/button_zl", LT),
    c("ZR", "right_joycon/button_zr", RT),
    c("Plus", "right_joycon/button_plus", START),
    c("Moins", "left_joycon/button_minus", BACK),
    c("Haut", "left_joycon/dpad_up", UP),
    c("Bas", "left_joycon/dpad_down", DOWN),
    c("Gauche", "left_joycon/dpad_left", LEFT),
    c("Droite", "left_joycon/dpad_right", RIGHT),
    c("Clic stick gauche", "left_joycon_stick/stick_button", L3),
    c("Clic stick droit", "right_joycon_stick/stick_button", R3),
    c("Stick gauche : haut", "left_joycon_stick/stick_up", STICKS),
    c(
        "Stick gauche : bas",
        "left_joycon_stick/stick_down",
        STICKS + 1,
    ),
    c(
        "Stick gauche : gauche",
        "left_joycon_stick/stick_left",
        STICKS + 2,
    ),
    c(
        "Stick gauche : droite",
        "left_joycon_stick/stick_right",
        STICKS + 3,
    ),
    c(
        "Stick droit : haut",
        "right_joycon_stick/stick_up",
        STICKS + 4,
    ),
    c(
        "Stick droit : bas",
        "right_joycon_stick/stick_down",
        STICKS + 5,
    ),
    c(
        "Stick droit : gauche",
        "right_joycon_stick/stick_left",
        STICKS + 6,
    ),
    c(
        "Stick droit : droite",
        "right_joycon_stick/stick_right",
        STICKS + 7,
    ),
];

/// Mêmes places que sur la manette de la GameCube.
const GAMECUBE: &[Control] = &[
    c("A", "Buttons/A", SOUTH),
    c("B", "Buttons/B", WEST),
    c("X", "Buttons/X", EAST),
    c("Y", "Buttons/Y", NORTH),
    c("Z", "Buttons/Z", RB),
    c("L", "Triggers/L", LT),
    c("R", "Triggers/R", RT),
    c("Start", "Buttons/Start", START),
    c("Croix haut", "D-Pad/Up", UP),
    c("Croix bas", "D-Pad/Down", DOWN),
    c("Croix gauche", "D-Pad/Left", LEFT),
    c("Croix droite", "D-Pad/Right", RIGHT),
    c("Stick haut", "Main Stick/Up", STICKS),
    c("Stick bas", "Main Stick/Down", STICKS + 1),
    c("Stick gauche", "Main Stick/Left", STICKS + 2),
    c("Stick droite", "Main Stick/Right", STICKS + 3),
    c("Stick C haut", "C-Stick/Up", STICKS + 4),
    c("Stick C bas", "C-Stick/Down", STICKS + 5),
    c("Stick C gauche", "C-Stick/Left", STICKS + 6),
    c("Stick C droite", "C-Stick/Right", STICKS + 7),
];

/// PS1 et PS2 : PCSX2 et DuckStation donnent les mêmes noms.
const PLAYSTATION: &[Control] = &[
    c("Croix", "Cross", SOUTH),
    c("Rond", "Circle", EAST),
    c("Carré", "Square", WEST),
    c("Triangle", "Triangle", NORTH),
    c("L1", "L1", LB),
    c("R1", "R1", RB),
    c("L2", "L2", LT),
    c("R2", "R2", RT),
    c("L3", "L3", L3),
    c("R3", "R3", R3),
    c("Start", "Start", START),
    c("Select", "Select", BACK),
    c("Haut", "Up", UP),
    c("Bas", "Down", DOWN),
    c("Gauche", "Left", LEFT),
    c("Droite", "Right", RIGHT),
    c("Stick gauche : haut", "LUp", STICKS),
    c("Stick gauche : bas", "LDown", STICKS + 1),
    c("Stick gauche : gauche", "LLeft", STICKS + 2),
    c("Stick gauche : droite", "LRight", STICKS + 3),
    c("Stick droit : haut", "RUp", STICKS + 4),
    c("Stick droit : bas", "RDown", STICKS + 5),
    c("Stick droit : gauche", "RLeft", STICKS + 6),
    c("Stick droit : droite", "RRight", STICKS + 7),
];

const PSP: &[Control] = &[
    c("Croix", "Cross", SOUTH),
    c("Rond", "Circle", EAST),
    c("Carré", "Square", WEST),
    c("Triangle", "Triangle", NORTH),
    c("L", "L", LB),
    c("R", "R", RB),
    c("Start", "Start", START),
    c("Select", "Select", BACK),
    c("Haut", "Up", UP),
    c("Bas", "Down", DOWN),
    c("Gauche", "Left", LEFT),
    c("Droite", "Right", RIGHT),
    c("Stick haut", "An.Up", STICKS),
    c("Stick bas", "An.Down", STICKS + 1),
    c("Stick gauche", "An.Left", STICKS + 2),
    c("Stick droite", "An.Right", STICKS + 3),
];

/// Touches dont le nom ne dépend pas de la langue du clavier : code Windows, nom affiché, code Qt
/// (melonDS, Azahar), puis nom dans PCSX2, Dolphin, DuckStation, Ryujinx et code de PPSSPP.
type Special = (
    u16,
    &'static str,
    u32,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    u16,
);
#[rustfmt::skip]
const SPECIAL: &[Special] = &[
    (0x01, "Clic gauche", 0, "", "Click 0", "", "", 1002),
    (0x02, "Clic droit", 0, "", "Click 1", "", "", 1003),
    (0x04, "Clic molette", 0, "", "Click 2", "", "", 1005),
    (0x08, "Retour arrière", 0x0100_0003, "Backspace", "BACK", "Backspace", "BackSpace", 67),
    (0x09, "Tab", 0x0100_0001, "Tab", "TAB", "Tab", "Tab", 61),
    (0x0D, "Entrée", 0x0100_0004, "Return", "RETURN", "Enter", "Enter", 66),
    (0x14, "Verr. maj", 0x0100_0024, "CapsLock", "CAPITAL", "CapsLock", "CapsLock", 115),
    (0x1B, "Échap", 0x0100_0000, "Escape", "ESCAPE", "Escape", "Escape", 111),
    (0x20, "Espace", 0x20, "Space", "SPACE", "Space", "Space", 62),
    (0x21, "Page haut", 0x0100_0016, "PageUp", "PRIOR", "PageUp", "PageUp", 92),
    (0x22, "Page bas", 0x0100_0017, "PageDown", "NEXT", "PageDown", "PageDown", 93),
    (0x23, "Fin", 0x0100_0011, "End", "END", "End", "End", 123),
    (0x24, "Début", 0x0100_0010, "Home", "HOME", "Home", "Home", 122),
    (0x25, "Flèche gauche", 0x0100_0012, "Left", "LEFT", "LeftArrow", "Left", 21),
    (0x26, "Flèche haut", 0x0100_0013, "Up", "UP", "UpArrow", "Up", 19),
    (0x27, "Flèche droite", 0x0100_0014, "Right", "RIGHT", "RightArrow", "Right", 22),
    (0x28, "Flèche bas", 0x0100_0015, "Down", "DOWN", "DownArrow", "Down", 20),
    (0x2D, "Inser", 0x0100_0006, "Insert", "INSERT", "Insert", "Insert", 124),
    (0x2E, "Suppr", 0x0100_0007, "Delete", "DELETE", "Delete", "Delete", 112),
    (0x60, "Pavé 0", 0x30, "Numpad0", "NUMPAD0", "Numpad0", "Keypad0", 144),
    (0x61, "Pavé 1", 0x31, "Numpad1", "NUMPAD1", "Numpad1", "Keypad1", 145),
    (0x62, "Pavé 2", 0x32, "Numpad2", "NUMPAD2", "Numpad2", "Keypad2", 146),
    (0x63, "Pavé 3", 0x33, "Numpad3", "NUMPAD3", "Numpad3", "Keypad3", 147),
    (0x64, "Pavé 4", 0x34, "Numpad4", "NUMPAD4", "Numpad4", "Keypad4", 148),
    (0x65, "Pavé 5", 0x35, "Numpad5", "NUMPAD5", "Numpad5", "Keypad5", 149),
    (0x66, "Pavé 6", 0x36, "Numpad6", "NUMPAD6", "Numpad6", "Keypad6", 150),
    (0x67, "Pavé 7", 0x37, "Numpad7", "NUMPAD7", "Numpad7", "Keypad7", 151),
    (0x68, "Pavé 8", 0x38, "Numpad8", "NUMPAD8", "Numpad8", "Keypad8", 152),
    (0x69, "Pavé 9", 0x39, "Numpad9", "NUMPAD9", "Numpad9", "Keypad9", 153),
    (0x6A, "Pavé *", 0x2A, "NumpadAsterisk", "MULTIPLY", "NumpadMultiply", "KeypadMultiply", 155),
    (0x6B, "Pavé +", 0x2B, "NumpadPlus", "ADD", "NumpadAdd", "KeypadAdd", 157),
    (0x6D, "Pavé -", 0x2D, "NumpadMinus", "SUBTRACT", "NumpadSubtract", "KeypadSubtract", 156),
    (0x6E, "Pavé .", 0x2E, "NumpadPeriod", "DECIMAL", "NumpadDecimal", "KeypadDecimal", 158),
    (0x6F, "Pavé /", 0x2F, "NumpadSlash", "DIVIDE", "NumpadDivide", "KeypadDivide", 154),
    (0x70, "F1", 0x0100_0030, "F1", "F1", "F1", "F1", 131),
    (0x71, "F2", 0x0100_0031, "F2", "F2", "F2", "F2", 132),
    (0x72, "F3", 0x0100_0032, "F3", "F3", "F3", "F3", 133),
    (0x73, "F4", 0x0100_0033, "F4", "F4", "F4", "F4", 134),
    (0x74, "F5", 0x0100_0034, "F5", "F5", "F5", "F5", 135),
    (0x75, "F6", 0x0100_0035, "F6", "F6", "F6", "F6", 136),
    (0x76, "F7", 0x0100_0036, "F7", "F7", "F7", "F7", 137),
    (0x77, "F8", 0x0100_0037, "F8", "F8", "F8", "F8", 138),
    (0x78, "F9", 0x0100_0038, "F9", "F9", "F9", "F9", 139),
    (0x79, "F10", 0x0100_0039, "F10", "F10", "F10", "F10", 140),
    (0x7A, "F11", 0x0100_003A, "F11", "F11", "F11", "F11", 141),
    (0x7B, "F12", 0x0100_003B, "F12", "F12", "F12", "F12", 142),
    (0xA0, "Maj gauche", 0x0100_0020, "Shift", "LSHIFT", "LeftShift", "ShiftLeft", 59),
    (0xA1, "Maj droite", 0x0100_0020, "Shift", "RSHIFT", "RightShift", "ShiftRight", 60),
    (0xA2, "Ctrl gauche", 0x0100_0021, "Control", "LCONTROL", "LeftControl", "ControlLeft", 113),
    (0xA3, "Ctrl droite", 0x0100_0021, "Control", "RCONTROL", "RightControl", "ControlRight", 114),
    (0xA4, "Alt", 0x0100_0023, "Alt", "LMENU", "LeftAlt", "AltLeft", 57),
    // Qt voit « Alt Gr » de deux façons selon la langue du clavier.
    (0xA5, "Alt Gr", 0, "", "RMENU", "RightAlt", "AltRight", 58),
];

/// Touches de caractères, par leur place : Dolphin, DuckStation et Ryujinx leur donnent le nom
/// gravé sur un clavier américain.
#[rustfmt::skip]
const PLACES: &[(u32, &str, &str, &str)] = &[
    (0x0C, "MINUS", "Minus", "Minus"),
    (0x0D, "EQUALS", "Equal", "Plus"),
    (0x1A, "LBRACKET", "BracketLeft", "BracketLeft"),
    (0x1B, "RBRACKET", "BracketRight", "BracketRight"),
    (0x27, "SEMICOLON", "Semicolon", "Semicolon"),
    (0x28, "APOSTROPHE", "Quote", "Quote"),
    (0x29, "GRAVE", "Backquote", ""),
    (0x2B, "BACKSLASH", "Backslash", "BackSlash"),
    (0x33, "COMMA", "Comma", "Comma"),
    (0x34, "PERIOD", "Period", "Period"),
    (0x35, "SLASH", "Slash", "Slash"),
    (0x56, "OEM_102", "IntlBackslash", ""),
];

/// Noms de Qt pour les caractères, utilisés par PCSX2.
#[rustfmt::skip]
const CHARS: &[(char, &str)] = &[
    ('!', "Exclam"), ('"', "QuoteDbl"), ('#', "NumberSign"), ('$', "Dollar"), ('%', "Percent"),
    ('&', "Ampersand"), ('\'', "Apostrophe"), ('(', "ParenLeft"), (')', "ParenRight"),
    ('*', "Asterisk"), ('+', "Plus"), (',', "Comma"), ('-', "Minus"), ('.', "Period"),
    ('/', "Slash"), (':', "Colon"), (';', "Semicolon"), ('<', "Less"), ('=', "Equal"),
    ('[', "BracketLeft"), ('\\', "Backslash"), (']', "BracketRight"), ('_', "Underscore"),
    ('`', "QuoteLeft"), ('²', "twosuperior"), ('À', "Agrave"), ('Ç', "Ccedilla"),
    ('È', "Egrave"), ('É', "Eacute"), ('Ù', "Ugrave"),
];

/// Codes Android de PPSSPP pour les touches de ponctuation, par code Windows.
#[rustfmt::skip]
const ANDROID: &[(u16, u16)] = &[
    (0xBA, 74), (0xBC, 55), (0xBD, 69), (0xBE, 56), (0xBF, 76), (0xC0, 68), (0xDB, 71),
    (0xDC, 73), (0xDD, 72), (0xDE, 75), (0xDF, 68), (0xE2, 1001),
];

/// Caractère d'une touche seule, en majuscule. `None` : touche morte ou sans caractère.
fn character(vk: u16) -> Option<char> {
    // SAFETY: simple lecture de la table du clavier.
    let code = unsafe { MapVirtualKeyW(vk.into(), MAPVK_VK_TO_CHAR) };
    let char = char::from_u32(code)?;
    (code > 0x20).then(|| char.to_uppercase().next().unwrap_or(char))
}

/// Nom américain de la touche, d'après sa place : Dolphin, DuckStation, Ryujinx.
fn place(vk: u16) -> Option<[String; 3]> {
    // SAFETY: simple lecture de la table du clavier.
    let scan = unsafe { MapVirtualKeyW(vk.into(), MAPVK_VK_TO_VSC) };
    for (first, keys) in [
        (0x02, "1234567890"),
        (0x10, "QWERTYUIOP"),
        (0x1E, "ASDFGHJKL"),
        (0x2C, "ZXCVBNM"),
    ] {
        let index = scan.wrapping_sub(first) as usize;
        if let Some(key) = keys.get(index..index.wrapping_add(1)) {
            let digit = if first == 0x02 { "Number" } else { "" };
            return Some([key.into(), key.into(), format!("{digit}{key}")]);
        }
    }
    let (_, dolphin, duck, ryujinx) = PLACES.iter().find(|p| p.0 == scan)?;
    Some([dolphin, duck, ryujinx].map(|name| name.to_string()))
}

/// Nom d'une touche dans le fichier de l'émulateur. `None` : non prise en charge.
fn key(kind: Kind, vk: u16) -> Option<String> {
    let special = SPECIAL.iter().find(|s| s.0 == vk);
    let name = match kind {
        MelonDs | Azahar => {
            let code = match special {
                Some(s) => s.2,
                None => character(vk)? as u32,
            };
            match (kind, vk) {
                _ if code == 0 => String::new(),
                // melonDS distingue la touche de droite par le bit 31.
                (MelonDs, 0xA1 | 0xA3) => ((code | 1 << 31) as i32).to_string(),
                (MelonDs, _) => code.to_string(),
                _ => format!("code:{code}"),
            }
        }
        Pcsx2 => match (vk, special) {
            (1 | 2 | 4, _) => return mouse(vk),
            (_, Some(s)) => s.3.into(),
            _ => match character(vk)? {
                char if char.is_ascii_alphanumeric() => char.to_string(),
                char => CHARS.iter().find(|c| c.0 == char)?.1.into(),
            },
        },
        Dolphin => match special {
            Some(s) => s.4.into(),
            None => place(vk)?[0].clone(),
        },
        DuckStation => match (vk, special) {
            (1 | 2 | 4, _) => return mouse(vk),
            (_, Some(s)) => s.5.into(),
            _ => place(vk)?[1].clone(),
        },
        Ryujinx => match special {
            Some(s) => s.6.into(),
            None => place(vk)?[2].clone(),
        },
        Ppsspp => {
            let code = match vk {
                _ if special.is_some() => special?.7,
                0x30..=0x39 => vk - 0x30 + 7,
                0x41..=0x5A => vk - 0x41 + 29,
                _ => ANDROID.iter().find(|a| a.0 == vk)?.1,
            };
            let device = if matches!(vk, 1 | 2 | 4) { 2 } else { 1 };
            return Some(format!("{device}-{code}"));
        }
    };
    let prefix = match kind {
        Dolphin => "DInput/0/Keyboard Mouse:",
        Pcsx2 | DuckStation => "Keyboard/",
        _ => "",
    };
    (!name.is_empty()).then(|| format!("{prefix}{name}"))
}

/// Bouton de souris, écrit pareil dans PCSX2 et DuckStation.
fn mouse(vk: u16) -> Option<String> {
    let name = match vk {
        1 => "Left",
        2 => "Right",
        _ => "Middle",
    };
    Some(format!("Pointer-0/{name}Button"))
}

fn spell(kind: Kind, input: Input) -> Option<String> {
    let index = match input {
        Input::Key(vk) => return key(kind, vk),
        Input::Pad(index) => index,
    };
    let name = PADS[index][1 + kind as usize];
    let prefix = match kind {
        Dolphin => "XInput/0/Gamepad:",
        Pcsx2 | DuckStation => "SDL-0/",
        Ppsspp => "20-",
        _ => "",
    };
    (!name.is_empty()).then(|| format!("{prefix}{name}"))
}

/// Nom affiché.
pub fn name(input: Input) -> String {
    match input {
        Input::Pad(index) => PADS[index][0].into(),
        Input::Key(vk) => match (SPECIAL.iter().find(|s| s.0 == vk), character(vk)) {
            (Some(s), _) => s.1.into(),
            // Le chiffre se reconnaît mieux que le signe qu'il donne sur un clavier français.
            _ if (0x30..=0x39).contains(&vk) => (vk - 0x30).to_string(),
            (_, Some(char)) => char.into(),
            _ => format!("Touche {vk}"),
        },
    }
}

/// Touche par défaut de chaque bouton. Elle est choisie par sa place : « ZQSD » sur un clavier
/// français, « WASD » sur un clavier américain.
fn default_key(kind: Kind, pad: usize) -> Input {
    let stick = [0x11, 0x1F, 0x1E, 0x20];
    let scan = match pad {
        NORTH => 0x17,
        WEST => 0x24,
        SOUTH => 0x25,
        EAST => 0x26,
        LB => 0x10,
        RB => 0x12,
        LT => 0x02,
        RT => 0x04,
        L3 => 0x03,
        R3 => 0x05,
        START => return Input::Key(0x0D),
        BACK => return Input::Key(0x08),
        // Sans stick, la croix prend sa place : la main droite est sur les autres boutons.
        UP..=RIGHT if kind == MelonDs => stick[pad - UP],
        UP..=RIGHT => return Input::Key([0x26, 0x28, 0x25, 0x27][pad - UP]),
        _ if pad < STICKS + 4 => stick[pad - STICKS],
        _ => [0x14, 0x22, 0x21, 0x23][pad - STICKS - 4],
    };
    // SAFETY: simple lecture de la table du clavier.
    Input::Key(unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK) } as u16)
}

/// Touche du clavier que Gamarium sait nommer.
pub fn is_keyboard(vk: u16) -> bool {
    !matches!(vk, 1..=6) && (SPECIAL.iter().any(|s| s.0 == vk) || character(vk).is_some())
}

/// Touches du stick gauche par défaut : « ZQSD » en français, « WASD » en américain.
pub fn stick_keys() -> [u16; 4] {
    // SAFETY: simple lecture de la table du clavier.
    [0x11, 0x1F, 0x1E, 0x20].map(|scan| unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK) } as u16)
}

/// Touches et boutons de souris enfoncés.
pub fn pressed_keys() -> Vec<u16> {
    // Maj, Ctrl et Alt ont aussi un code par côté, plus loin dans la liste.
    let keys = (1..=0xFE).filter(|vk| !matches!(vk, 0x10..=0x12));
    // SAFETY: lit l'état d'une touche, sans mémoire partagée.
    keys.filter(|&vk| unsafe { GetAsyncKeyState(vk.into()) } < 0)
        .collect()
}

/// Attente d'une touche pour `control`.
pub struct Capture {
    pub control: usize,
    /// Tout a été relâché : le clic qui a ouvert l'attente ne compte pas.
    armed: bool,
    got: Option<u16>,
}

pub enum Captured {
    Waiting,
    Cancelled,
    Done(Input),
}

impl Capture {
    pub fn new(control: usize) -> Self {
        Self {
            control,
            armed: false,
            got: None,
        }
    }

    /// Rend la touche une fois relâchée, pour qu'elle n'agisse pas aussi sur la fenêtre.
    pub fn poll(&mut self) -> Captured {
        if !pad::in_front() {
            return Captured::Cancelled;
        }
        self.step(&pressed_keys())
    }

    pub fn step(&mut self, keys: &[u16]) -> Captured {
        const ESCAPE: u16 = 0x1B;
        if keys.is_empty() {
            self.armed = true;
            return match self.got {
                Some(ESCAPE) => Captured::Cancelled,
                Some(vk) => Captured::Done(Input::Key(vk)),
                None => Captured::Waiting,
            };
        }
        if self.armed && self.got.is_none() {
            self.got = if keys.contains(&ESCAPE) {
                Some(ESCAPE)
            } else {
                // « Alt Gr » enfonce aussi « Ctrl gauche » : le code le plus haut est le bon.
                keys.last().copied()
            };
        }
        Captured::Waiting
    }
}

/// Fichier de touches d'un émulateur, relu à chaque affichage.
pub struct Mapping {
    kind: Kind,
    file: PathBuf,
    text: String,
    pub controls: &'static [Control],
    /// Pour chaque bouton : clavier ou souris, puis manette.
    pub slots: Vec<[Slot; 2]>,
}

fn kind(emulator: &Emulator) -> Option<(Kind, &'static [Control])> {
    Some(match tuning::known(emulator)? {
        "melonDS" => (MelonDs, NDS),
        "Azahar" => (Azahar, N3DS),
        "Ryujinx" => (Ryujinx, SWITCH),
        "Dolphin" => (Dolphin, GAMECUBE),
        "PCSX2" => (Pcsx2, PLAYSTATION),
        "DuckStation" => (DuckStation, PLAYSTATION),
        "PPSSPP" => (Ppsspp, PSP),
        _ => return None,
    })
}

/// Copie faite avant le premier changement de touches.
const BEFORE: &str = ".touches-avant-gamarium";

/// Touches actuelles. `Ok(None)` : émulateur jamais ouvert.
pub fn load(emulator: &Emulator, config: Option<&Path>) -> Result<Option<Mapping>, String> {
    let (Some((kind, controls)), Some(config)) = (kind(emulator), config) else {
        return Ok(None);
    };
    let file = match kind {
        Dolphin => config.with_file_name("GCPadNew.ini"),
        Ppsspp => config.with_file_name("controls.ini"),
        _ => config.into(),
    };
    let mut text = match fs::read_to_string(&file) {
        Ok(text) => text,
        // Dolphin ne crée ce fichier que si on ouvre sa fenêtre de touches.
        Err(_) if !file.exists() && kind == Dolphin => String::new(),
        Err(_) if !file.exists() => return Ok(None),
        Err(e) => return Err(format!("{} : {e}", file.display())),
    };
    if kind == Dolphin && !text.contains("[GCPad1]") {
        text = put(&text, "GCPad1", "Device", "DInput/0/Keyboard Mouse").unwrap_or_default();
        text = defaults(kind, controls, &text, false)?;
    }
    let slots = read(kind, controls, &text)?;
    Ok(Some(Mapping {
        kind,
        file,
        text,
        controls,
        slots,
    }))
}

impl Mapping {
    /// Clavier et manette ensemble. Sinon, l'émulateur n'accepte qu'un des deux.
    pub fn both(&self) -> bool {
        !matches!(self.kind, Azahar | Ryujinx)
    }

    /// Manette choisie, pour un émulateur qui n'accepte qu'un des deux.
    pub fn uses_pad(&self) -> bool {
        uses_pad(self.kind, &self.text)
    }

    /// Boutons de la console réglés sur cette entrée de la manette.
    pub fn on_pad(&self, pad: usize) -> Vec<usize> {
        on_pad(&self.slots, pad)
    }

    /// L'émulateur sait utiliser cette entrée, et Gamarium sait l'écrire.
    pub fn accepts(&self, pad: usize) -> bool {
        spell(self.kind, Input::Pad(pad)).is_some() && (self.both() || pad < STICKS)
    }

    /// Ce que fait un bouton de la manette. L'ancien bouton de la console prend la place laissée.
    pub fn assign(
        &self,
        emulator: &Emulator,
        pad: usize,
        control: Option<usize>,
    ) -> Result<(), String> {
        let text = assign(
            self.kind,
            self.controls,
            &self.slots,
            &self.text,
            pad,
            control,
        )?;
        self.save(emulator, text)
    }

    /// Nom commun de quatre sens réglés ensemble, par exemple un stick entier.
    pub fn whole(&self, ways: &[usize]) -> Option<&'static str> {
        if !self.both() && ways[0] >= STICKS {
            let right = ways[0] > STICKS;
            return Some(if right { "Stick droit" } else { "Stick gauche" });
        }
        let controls: Vec<usize> = ways.iter().filter_map(|w| self.on_pad(*w).pop()).collect();
        let pads: Vec<usize> = controls.iter().map(|c| self.controls[*c].pad).collect();
        let name = match pads.first()? {
            &UP => "Croix",
            &STICKS => "Stick gauche",
            20 => "Stick droit",
            _ => return None,
        };
        let follows = pads.windows(2).all(|p| p[1] == p[0] + 1);
        (pads.len() == 4 && follows).then_some(name)
    }

    /// Choix proposé pour cette entrée : un sens pour un sens, un bouton pour un bouton.
    pub fn offered(&self, control: usize, pad: usize) -> bool {
        let place = self.controls[control].pad;
        match pad {
            UP..=RIGHT => self.both() || place < STICKS,
            _ => {
                (pad >= STICKS) == (place >= STICKS)
                    || pad >= STICKS && (UP..=RIGHT).contains(&place)
            }
        }
    }

    pub fn mouse(&self) -> bool {
        key(self.kind, 1).is_some()
    }

    /// Le premier changement de touches peut être annulé.
    pub fn has_before(&self) -> bool {
        let before = fs::read_to_string(tuning::copy(&self.file, BEFORE));
        before.is_ok_and(|text| {
            transplant(self.kind, self.controls, &text, &self.text).is_ok_and(|t| t != self.text)
        })
    }

    /// Change une touche du clavier. `input` vide : l'enlève.
    pub fn set(
        &self,
        emulator: &Emulator,
        control: usize,
        input: Option<Input>,
    ) -> Result<(), String> {
        let spelled = match input {
            None => None,
            Some(input) => Some(spell(self.kind, input).ok_or_else(|| {
                let name = name(input);
                format!("{} n'accepte pas « {name} » ici.", emulator.name)
            })?),
        };
        let control = &self.controls[control];
        self.save(
            emulator,
            write(self.kind, &self.text, control, false, spelled)?,
        )
    }

    /// Règle tous les boutons, au clavier ou à la manette.
    pub fn set_defaults(&self, emulator: &Emulator, pad: bool) -> Result<(), String> {
        self.save(emulator, self.defaults(emulator, pad)?)
    }

    fn defaults(&self, emulator: &Emulator, pad: bool) -> Result<String, String> {
        if self.kind == Ryujinx {
            let id = if pad { Some(sdl_pad(emulator)?) } else { None };
            return ryujinx_defaults(&self.text, id);
        }
        defaults(self.kind, self.controls, &self.text, pad)
    }

    /// Passe au clavier ou à la manette, avec les touches laissées la dernière fois.
    pub fn switch(&self, emulator: &Emulator, pad: bool) -> Result<(), String> {
        tuning::check_closed(emulator)?;
        let stash = |pad| {
            let suffix = if pad {
                ".manette-gamarium"
            } else {
                ".clavier-gamarium"
            };
            tuning::copy(&self.file, suffix)
        };
        let last = fs::read_to_string(stash(pad)).ok();
        let text = match last.filter(|text| uses_pad(self.kind, text) == pad) {
            Some(last) => transplant(self.kind, self.controls, &last, &self.text)?,
            None => self.defaults(emulator, pad)?,
        };
        tuning::replace(&stash(!pad), &self.text)?;
        self.save(emulator, text)
    }

    /// Remet les touches d'avant le premier changement, sans toucher aux autres réglages.
    pub fn restore(&self, emulator: &Emulator) -> Result<(), String> {
        let before = tuning::copy(&self.file, BEFORE);
        let before =
            fs::read_to_string(&before).map_err(|e| format!("{} : {e}", before.display()))?;
        self.save(
            emulator,
            transplant(self.kind, self.controls, &before, &self.text)?,
        )
    }

    fn save(&self, emulator: &Emulator, text: String) -> Result<(), String> {
        // L'émulateur réécrit son fichier en quittant.
        tuning::check_closed(emulator)?;
        let before = tuning::copy(&self.file, BEFORE);
        if self.file.exists() && !before.exists() {
            fs::copy(&self.file, &before).map_err(|e| format!("{} : {e}", before.display()))?;
        }
        tuning::replace(&self.file, &text)
    }
}

fn on_pad(slots: &[[Slot; 2]], pad: usize) -> Vec<usize> {
    let is = |i: &usize| slots[*i][1] == Slot::Is(Input::Pad(pad));
    (0..slots.len()).filter(is).collect()
}

fn assign(
    kind: Kind,
    controls: &[Control],
    slots: &[[Slot; 2]],
    text: &str,
    pad: usize,
    control: Option<usize>,
) -> Result<String, String> {
    let left = control.and_then(|i| match slots[i][1] {
        Slot::Is(input) => spell(kind, input),
        _ => None,
    });
    let mut text = text.to_string();
    for old in on_pad(slots, pad) {
        text = write(kind, &text, &controls[old], true, left.clone())?;
    }
    if let Some(i) = control {
        text = write(
            kind,
            &text,
            &controls[i],
            true,
            spell(kind, Input::Pad(pad)),
        )?;
    }
    Ok(text)
}

fn section(kind: Kind) -> &'static str {
    match kind {
        Azahar => "Controls",
        Dolphin => "GCPad1",
        Ppsspp => "ControlMapping",
        _ => "Pad1",
    }
}

fn melon_section(pad: bool) -> &'static str {
    if pad {
        "Instance0.Joystick"
    } else {
        "Instance0.Keyboard"
    }
}

/// Nom complet d'une touche d'Azahar, dans le profil choisi.
fn azahar_key(text: &str, key: &str) -> String {
    let profile = find(text, "Controls", "profile").and_then(|r| text[r].parse::<u32>().ok());
    format!("profiles\\{}\\{key}", profile.unwrap_or(0) + 1)
}

/// Valeur d'un paramètre de « a:1,b:2 ».
fn param<'a>(params: &'a str, name: &str) -> Option<&'a str> {
    let mut pairs = params.split(',').filter_map(|p| p.split_once(':'));
    pairs.find(|(key, _)| *key == name).map(|(_, value)| value)
}

/// Azahar range les paramètres de chaque sens d'un stick dans ceux du stick.
fn nest(params: &str) -> String {
    let params = params.replace('$', "$2");
    params.replace(':', "$0").replace(',', "$1")
}

fn unnest(params: &str) -> String {
    let params = params.replace("$0", ":").replace("$1", ",");
    params.replace("$2", "$")
}

/// Paramètres d'une touche d'Azahar réduits à ce que donne `spell`, et manette ou non.
fn azahar_slot(params: &str) -> Option<(String, bool)> {
    match param(params, "engine")? {
        "keyboard" => Some((format!("code:{}", param(params, "code")?), false)),
        "sdl" if param(params, "api") == Some("controller") => {
            let short = match (param(params, "button"), param(params, "axis")) {
                (Some(button), _) => format!("button:{button}"),
                (_, Some(axis)) => {
                    format!("axis:{axis},direction:{}", param(params, "direction")?)
                }
                _ => params.into(),
            };
            Some((short, true))
        }
        "null" => None,
        engine => Some((params.into(), engine == "sdl")),
    }
}

fn azahar_value(text: &str, key: &str) -> Option<String> {
    let range = find(text, "Controls", &azahar_key(text, key))?;
    Some(text[range].trim_matches('"').into())
}

/// Réglages d'un bouton, tels qu'écrits. Seulement les émulateurs qui en acceptent plusieurs.
fn alternatives(kind: Kind, text: &str, key: &str) -> Vec<String> {
    let all = |separator: char| {
        let value = find(text, section(kind), key).map_or("", |range| &text[range]);
        // Une formule écrite à la main dans Dolphin reste entière.
        if value.contains('(') {
            vec![value.to_string()]
        } else {
            let parts = value.split(separator).map(|part| part.trim().to_string());
            parts.filter(|part| !part.is_empty()).collect()
        }
    };
    match kind {
        Dolphin => all('|'),
        Ppsspp => all(','),
        _ => lines(text, section(kind), key),
    }
}

/// PCSX2 et DuckStation répètent la ligne pour chaque réglage d'un même bouton.
fn lines(text: &str, section: &str, key: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text.to_string();
    while let Some(range) = find(&rest, section, key) {
        found.push(rest[range.clone()].to_string());
        rest = without_line(&rest, range.start);
    }
    found.retain(|value| !value.is_empty());
    found
}

fn without_line(text: &str, at: usize) -> String {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i + 1);
    format!("{}{}", &text[..start], &text[end..])
}

/// Réglage écrit comme dans `spell`, et manette ou non.
fn normal(kind: Kind, alternative: &str, device: &str) -> (String, bool) {
    match kind {
        Dolphin => {
            let name = alternative.trim_matches('`');
            let name = match name.contains(':') {
                true => name.to_string(),
                false => format!("{device}:{name}"),
            };
            let pad = !name.contains("DInput/0/Keyboard Mouse");
            (name, pad)
        }
        Ppsspp => {
            let pad = !(alternative.starts_with("1-") || alternative.starts_with("2-"));
            (alternative.into(), pad)
        }
        _ => {
            let pad = !(alternative.starts_with("Keyboard") || alternative.starts_with("Pointer"));
            (alternative.into(), pad)
        }
    }
}

fn read(kind: Kind, controls: &[Control], text: &str) -> Result<Vec<[Slot; 2]>, String> {
    let keys = (1..=0xFE).filter_map(|vk| Some((key(kind, vk)?, Input::Key(vk))));
    let pads = (0..PADS.len()).map(Input::Pad);
    let pads = pads.filter_map(|input| Some((spell(kind, input)?, input)));
    let inputs: Vec<(String, Input)> = keys.chain(pads).collect();
    let slot = |spelled: String, pad: bool| {
        let same = |(name, input): &&(String, Input)| {
            *name == spelled && matches!(input, Input::Pad(_)) == pad
        };
        match inputs.iter().find(same) {
            Some((_, input)) => Slot::Is(*input),
            None => Slot::Other(spelled),
        }
    };
    let device = find(text, "GCPad1", "Device").map_or("", |range| &text[range]);
    let entry = match kind {
        Ryujinx => Some(ryujinx_player(&ryujinx_json(text)?).cloned()),
        _ => None,
    };
    let of = |control: &Control| {
        let mut slots = [Slot::Empty, Slot::Empty];
        match kind {
            MelonDs => {
                for pad in [false, true] {
                    let range = find(text, melon_section(pad), control.key);
                    let value = range.map_or("-1", |range| &text[range]);
                    if value != "-1" {
                        slots[pad as usize] = slot(value.into(), pad);
                    }
                }
            }
            Azahar => {
                let (key, way) = control.key.split_once('/').unwrap_or((control.key, ""));
                let value = azahar_value(text, key).unwrap_or_default();
                let value = match way {
                    "" => value,
                    way => param(&value, way).map(unnest).unwrap_or_default(),
                };
                if let Some((spelled, pad)) = azahar_slot(&value) {
                    slots[pad as usize] = slot(spelled, pad);
                }
            }
            Ryujinx => {
                let entry = entry.iter().flatten().next();
                let pad = entry.is_some_and(ryujinx_pad);
                let value = entry.and_then(|e| e.pointer(&format!("/{}", control.key))?.as_str());
                if let Some(value) = value.filter(|v| *v != "Unbound") {
                    slots[pad as usize] = slot(value.into(), pad);
                }
            }
            _ => {
                for alternative in alternatives(kind, text, control.key) {
                    let (spelled, pad) = normal(kind, &alternative, device);
                    let place = &mut slots[pad as usize];
                    // Le premier réglage reconnu est affiché.
                    if !matches!(place, Slot::Is(_)) {
                        *place = slot(spelled, pad);
                    }
                }
            }
        }
        slots
    };
    Ok(controls.iter().map(of).collect())
}

/// Règle un bouton, au clavier ou à la manette, sans toucher à l'autre.
fn write(
    kind: Kind,
    text: &str,
    control: &Control,
    pad: bool,
    spelled: Option<String>,
) -> Result<String, String> {
    let missing = || format!("« {} » est absent du fichier de touches.", control.key);
    match kind {
        MelonDs => {
            let value = spelled.as_deref().unwrap_or("-1");
            put(text, melon_section(pad), control.key, value).ok_or_else(missing)
        }
        Azahar => {
            let params = match spelled {
                None => "engine:null".into(),
                Some(name) if !pad => format!("{name},engine:keyboard"),
                // « all » : n'importe quelle manette.
                Some(name) => {
                    let half = if name.starts_with("axis") {
                        ",threshold:0.5"
                    } else {
                        ""
                    };
                    format!("api:controller,{name},engine:sdl,maptype:all,port:0{half}")
                }
            };
            let (key, params) = match control.key.split_once('/') {
                None => (control.key, params),
                Some((stick, way)) => {
                    let old = azahar_value(text, stick).unwrap_or_default();
                    let mut new = String::from("engine:analog_from_button");
                    for name in ["up", "down", "left", "right", "modifier"] {
                        let value = match param(&old, name) {
                            _ if name == way => nest(&params),
                            Some(value) => value.into(),
                            None => nest("engine:null"),
                        };
                        new += &format!(",{name}:{value}");
                    }
                    let scale = param(&old, "modifier_scale").unwrap_or("0.500000");
                    (stick, format!("{new},modifier_scale:{scale}"))
                }
            };
            let key = azahar_key(text, key);
            put(text, "Controls", &key, &format!("\"{params}\"")).ok_or_else(missing)
        }
        Ryujinx => {
            let mut json = ryujinx_json(text)?;
            let pointer = format!("/{}", control.key);
            let entry = ryujinx_player_mut(&mut json).ok_or_else(missing)?;
            let place = entry.pointer_mut(&pointer).ok_or_else(missing)?;
            *place = json!(spelled.as_deref().unwrap_or("Unbound"));
            serde_json::to_string_pretty(&json).map_err(|e| e.to_string())
        }
        _ => {
            let device = find(text, "GCPad1", "Device").map_or("", |range| &text[range]);
            let mut all = alternatives(kind, text, control.key);
            all.retain(|alternative| normal(kind, alternative, device).1 != pad);
            all.extend(spelled.map(|name| match kind {
                Dolphin => format!("`{name}`"),
                _ => name,
            }));
            let mut text = store(kind, text, control.key, &all);
            // Les gâchettes de la GameCube ont un réglage pour la course et un pour le clic.
            if control.key.starts_with("Triggers/") {
                text = store(kind, &text, &format!("{}-Analog", control.key), &all);
            }
            Ok(text)
        }
    }
}

fn store(kind: Kind, text: &str, key: &str, all: &[String]) -> String {
    let section = section(kind);
    let joined = match kind {
        Dolphin => all.join(" | "),
        Ppsspp => all.join(","),
        _ => {
            let mut text = text.to_string();
            while let Some(range) = find(&text, section, key) {
                text = without_line(&text, range.start);
            }
            for value in all.iter().rev() {
                text = tuning::insert(&text, section, key, value);
            }
            return text;
        }
    };
    // `put` réussit toujours pour une section qui a un nom.
    put(text, section, key, &joined).unwrap_or(text.into())
}

fn defaults(kind: Kind, controls: &[Control], text: &str, pad: bool) -> Result<String, String> {
    let mut text = text.to_string();
    for control in controls {
        if kind == Azahar && pad && control.pad >= STICKS {
            continue;
        }
        let input = match pad {
            true => Input::Pad(control.pad),
            false => default_key(kind, control.pad),
        };
        text = write(kind, &text, control, pad, spell(kind, input))?;
    }
    if kind == Azahar && pad {
        for (stick, x, y) in [("circle_pad", 0, 1), ("c_stick", 2, 3)] {
            let params = format!(
                "\"api:controller,axis_x:{x},axis_y:{y},deadzone:0.100000,engine:sdl,maptype:all,port:0\""
            );
            text = put(&text, "Controls", &azahar_key(&text, stick), &params).unwrap_or(text);
        }
    }
    Ok(text)
}

fn uses_pad(kind: Kind, text: &str) -> bool {
    match kind {
        // Un seul suffit : n'importe quel bouton peut être vide.
        Azahar => N3DS.iter().any(|control| {
            let key = control.key.split('/').next().unwrap_or(control.key);
            azahar_value(text, key).is_some_and(|v| param(&v, "engine") == Some("sdl"))
        }),
        Ryujinx => {
            let json = ryujinx_json(text).unwrap_or_default();
            ryujinx_player(&json).is_some_and(ryujinx_pad)
        }
        _ => false,
    }
}

/// Copie toutes les touches de `from` dans `text`, et rien d'autre.
fn transplant(kind: Kind, controls: &[Control], from: &str, text: &str) -> Result<String, String> {
    let mut text = text.to_string();
    if kind == Ryujinx {
        let (from, mut json) = (ryujinx_json(from)?, ryujinx_json(&text)?);
        for key in ["input_config", "player_input_assignments"] {
            if let Some(value) = from.get(key) {
                json[key] = value.clone();
            }
        }
        return serde_json::to_string_pretty(&json).map_err(|e| e.to_string());
    }
    for control in controls {
        let copies: Vec<(&str, String, String)> = match kind {
            MelonDs => [false, true]
                .map(|pad| (melon_section(pad), control.key.into(), control.key.into()))
                .into(),
            Azahar => {
                let key = control.key.split('/').next().unwrap_or_default();
                vec![("Controls", azahar_key(from, key), azahar_key(&text, key))]
            }
            _ => {
                let analog = format!("{}-Analog", control.key);
                let mut keys = vec![control.key];
                if control.key.starts_with("Triggers/") {
                    keys.push(&analog);
                }
                for key in keys {
                    text = store(kind, &text, key, &alternatives(kind, from, key));
                }
                continue;
            }
        };
        for (section, old, new) in copies {
            let range = find(from, section, &old);
            if range.is_none() && kind == MelonDs {
                text = put(&text, section, &new, "-1").unwrap_or(text);
            }
            if let Some(range) = range {
                text = put(&text, section, &new, &from[range]).unwrap_or(text);
                // Azahar : la marque « valeur d'origine » suit la valeur.
                let mark = |key: &str| format!("{key}\\default");
                if let Some(range) = find(from, section, &mark(&old)) {
                    text = put(&text, section, &mark(&new), &from[range]).unwrap_or(text);
                }
            }
        }
    }
    // Les noms courts de Dolphin dépendent de cette ligne.
    if kind == Dolphin
        && let Some(range) = find(from, "GCPad1", "Device")
    {
        text = put(&text, "GCPad1", "Device", &from[range]).unwrap_or(text);
    }
    Ok(text)
}

fn ryujinx_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("Réglages de Ryujinx illisibles : {e}"))
}

fn is_player_one(entry: &Value) -> bool {
    // « Handheld » : la console tenue en main, réglée à la place du joueur 1.
    matches!(entry["player_index"].as_str(), Some("Player1" | "Handheld"))
}

fn ryujinx_player(json: &Value) -> Option<&Value> {
    json["input_config"]
        .as_array()?
        .iter()
        .find(|e| is_player_one(e))
}

fn ryujinx_player_mut(json: &mut Value) -> Option<&mut Value> {
    let entries = json.get_mut("input_config")?.as_array_mut()?;
    entries.iter_mut().find(|e| is_player_one(e))
}

fn ryujinx_pad(entry: &Value) -> bool {
    entry["backend"]
        .as_str()
        .is_some_and(|b| b.starts_with("Gamepad"))
}

/// Joueur 1 au clavier, ou avec la manette donnée (identifiant et nom).
fn ryujinx_defaults(text: &str, pad: Option<(String, String)>) -> Result<String, String> {
    let mut json = ryujinx_json(text)?;
    let old = ryujinx_player(&json);
    let kept = |key: &str, value: &str| {
        old.and_then(|e| e[key].as_str())
            .unwrap_or(value)
            .to_string()
    };
    let controller_type = kept("controller_type", "ProController");
    let player = kept("player_index", "Player1");
    let is_pad = pad.is_some();
    let (id, name) = pad.unwrap_or(("0".into(), "Keyboard".into()));
    let mut entry = json!({
        "left_joycon_stick": {},
        "right_joycon_stick": {},
        "left_joycon": { "button_sl": "Unbound", "button_sr": "Unbound" },
        "right_joycon": { "button_sl": "Unbound", "button_sr": "Unbound" },
        "version": 1,
        "backend": if is_pad { "GamepadSDL3" } else { "WindowKeyboard" },
        "id": id,
        "name": name,
        "controller_type": controller_type,
        "player_index": player,
    });
    for control in SWITCH {
        if is_pad && control.pad >= STICKS {
            continue;
        }
        let input = match is_pad {
            true => Input::Pad(control.pad),
            false => default_key(Ryujinx, control.pad),
        };
        if let Some((group, key)) = control.key.split_once('/') {
            entry[group][key] = json!(spell(Ryujinx, input).unwrap_or("Unbound".into()));
        }
    }
    if is_pad {
        for (group, stick) in [
            ("left_joycon_stick", "Left"),
            ("right_joycon_stick", "Right"),
        ] {
            entry[group]["joystick"] = json!(stick);
            for key in ["invert_stick_x", "invert_stick_y", "rotate90_cw"] {
                entry[group][key] = json!(false);
            }
        }
        for (key, value) in [
            ("deadzone_left", 0.1),
            ("deadzone_right", 0.1),
            ("range_left", 1.0),
            ("range_right", 1.0),
            ("trigger_threshold", 0.5),
        ] {
            entry[key] = json!(value);
        }
        entry["motion"] = json!({
            "motion_backend": "GamepadDriver", "sensitivity": 100, "gyro_deadzone": 1, "enable_motion": true
        });
        entry["rumble"] = json!({
            "strong_rumble": 1.0, "weak_rumble": 1.0, "enable_rumble": false
        });
    }
    let assignment = json!({
        "player_index": player,
        "enable_dynamic_input_swap": false,
        "devices": [{
            "type": if is_pad { "Controller" } else { "Keyboard" }, "id": id, "profile_name": null
        }],
    });
    for (list, value) in [
        ("input_config", entry),
        ("player_input_assignments", assignment),
    ] {
        // Les versions plus anciennes n'ont pas la seconde liste.
        let Some(entries) = json.get_mut(list).and_then(Value::as_array_mut) else {
            continue;
        };
        match entries.iter_mut().find(|e| is_player_one(e)) {
            Some(old) => *old = value,
            None => entries.push(value),
        }
    }
    serde_json::to_string_pretty(&json).map_err(|e| e.to_string())
}

/// Identifiant et nom que Ryujinx donne à la première manette branchée. Il vient de SDL et
/// change avec le modèle : il est demandé à la copie de SDL livrée avec Ryujinx.
fn sdl_pad(emulator: &Emulator) -> Result<(String, String), String> {
    let dll = emulator.exe.with_file_name("SDL3.dll");
    // Un fil à part : SDL garde des fenêtres cachées sur celui qui l'ouvre.
    let found = std::thread::spawn(move || first_sdl_pad(&dll)).join();
    let guid = match found {
        Ok(Some(Some(pad))) => pad,
        Ok(Some(None)) => return Err("Allume ta manette, puis recommence.".into()),
        _ => return Err("Cette version de Ryujinx ne permet pas de lire la manette : règle-la une fois dans Ryujinx.".into()),
    };
    Ok((ryujinx_id(&guid.0), guid.1))
}

/// « 0- » : première manette de ce modèle. Ryujinx efface la somme de contrôle du nom.
fn ryujinx_id(guid: &[u8; 16]) -> String {
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let g = guid;
    format!(
        "0-0000{}-{}-{}-{}-{}",
        hex(&[g[1], g[0]]),
        hex(&[g[5], g[4]]),
        hex(&g[6..8]),
        hex(&g[8..10]),
        hex(&g[10..])
    )
}

/// `None` : SDL absent ou différent. `Some(None)` : aucune manette.
fn first_sdl_pad(dll: &Path) -> Option<Option<([u8; 16], String)>> {
    use std::ffi::{CStr, c_char, c_int, c_void};
    #[repr(C)]
    struct Guid([u8; 16]);
    const GAMEPAD: u32 = 0x2000;
    let path: Vec<u16> = dll.to_str()?.encode_utf16().chain([0]).collect();
    // SAFETY: chaque signature est celle de SDL 3, dont le numéro est vérifié par le nom du
    // fichier et la présence des six fonctions. La liste rendue par SDL finit par un zéro.
    unsafe {
        let module = LoadLibraryW(path.as_ptr());
        if module.is_null() {
            return None;
        }
        let function = |name: &CStr| GetProcAddress(module, name.as_ptr().cast());
        let init: extern "C" fn(u32) -> bool = std::mem::transmute(function(c"SDL_Init")?);
        let quit: extern "C" fn() = std::mem::transmute(function(c"SDL_Quit")?);
        let free: extern "C" fn(*mut c_void) = std::mem::transmute(function(c"SDL_free")?);
        let pads: extern "C" fn(*mut c_int) -> *mut u32 =
            std::mem::transmute(function(c"SDL_GetGamepads")?);
        let guid: extern "C" fn(u32) -> Guid =
            std::mem::transmute(function(c"SDL_GetJoystickGUIDForID")?);
        let name: extern "C" fn(u32) -> *const c_char =
            std::mem::transmute(function(c"SDL_GetJoystickNameForID")?);
        if !init(GAMEPAD) {
            return None;
        }
        let mut count = 0;
        let list = pads(&mut count);
        let first = (!list.is_null() && count > 0).then(|| {
            let id = *list;
            let name = name(id);
            let name = match name.is_null() {
                true => "Manette".into(),
                false => CStr::from_ptr(name).to_string_lossy().into_owned(),
            };
            (guid(id).0, name)
        });
        free(list.cast());
        quit();
        Some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [(Kind, &[Control], &str); 7] = [
        (MelonDs, NDS, "[Instance0]\nJoystickID = 0\n"),
        (Azahar, N3DS, "[Controls]\nprofile=0\n"),
        (
            Ryujinx,
            SWITCH,
            r#"{"version": 73, "input_config": [], "player_input_assignments": []}"#,
        ),
        (
            Dolphin,
            GAMECUBE,
            "[GCPad1]\nDevice = DInput/0/Keyboard Mouse\n",
        ),
        (Pcsx2, PLAYSTATION, "[Pad1]\nType = DualShock2\n"),
        (
            DuckStation,
            PLAYSTATION,
            "[Pad1]\nType = AnalogController\n",
        ),
        (Ppsspp, PSP, "\u{feff}[ControlMapping]\nPause = 1-111\n"),
    ];

    fn pad() -> Option<(String, String)> {
        Some(("0-x".into(), "Manette".into()))
    }

    #[test]
    fn defaults_are_read_back() {
        for (kind, controls, text) in ALL {
            for pad_side in [false, true] {
                let text = match kind {
                    Ryujinx => ryujinx_defaults(text, pad().filter(|_| pad_side)).unwrap(),
                    _ => defaults(kind, controls, text, pad_side).unwrap(),
                };
                assert_eq!(
                    uses_pad(kind, &text),
                    pad_side && matches!(kind, Azahar | Ryujinx)
                );
                let slots = read(kind, controls, &text).unwrap();
                for (control, slots) in controls.iter().zip(slots) {
                    if pad_side && control.pad >= STICKS && matches!(kind, Azahar | Ryujinx) {
                        continue;
                    }
                    let input = match pad_side {
                        true => Input::Pad(control.pad),
                        false => default_key(kind, control.pad),
                    };
                    let mut expected = [Slot::Empty, Slot::Empty];
                    expected[pad_side as usize] = Slot::Is(input);
                    assert_eq!(slots, expected, "{kind:?} {}", control.label);
                }
            }
        }
    }

    #[test]
    fn azahar_stays_on_the_pad_without_its_a_button() {
        let (_, controls, text) = ALL.into_iter().find(|(k, ..)| *k == Azahar).unwrap();
        let text = defaults(Azahar, controls, text, true).unwrap();
        let a = controls.iter().find(|c| c.key == "button_a").unwrap();
        let text = write(Azahar, &text, a, true, None).unwrap();
        assert!(uses_pad(Azahar, &text));
    }

    #[test]
    fn keyboard_and_pad_live_together() {
        for (kind, controls, text) in ALL {
            if matches!(kind, Azahar | Ryujinx) {
                continue;
            }
            let text = defaults(kind, controls, text, false).unwrap();
            let text = defaults(kind, controls, &text, true).unwrap();
            // Vider la manette laisse le clavier.
            let text = write(kind, &text, &controls[0], true, None).unwrap();
            let slots = read(kind, controls, &text).unwrap();
            let key = |i: usize| Slot::Is(default_key(kind, controls[i].pad));
            assert_eq!(slots[0], [key(0), Slot::Empty], "{kind:?}");
            assert_eq!(
                slots[1],
                [key(1), Slot::Is(Input::Pad(controls[1].pad))],
                "{kind:?}"
            );
        }
    }

    #[test]
    fn restoring_gives_the_same_buttons() {
        for (kind, controls, text) in ALL {
            let (before, after) = match kind {
                Ryujinx => (
                    ryujinx_defaults(text, None).unwrap(),
                    ryujinx_defaults(text, pad()).unwrap(),
                ),
                _ => {
                    let before = defaults(kind, controls, text, false).unwrap();
                    let after = defaults(kind, controls, &before, true).unwrap();
                    (before, after)
                }
            };
            assert_ne!(read(kind, controls, &before), read(kind, controls, &after));
            let back = transplant(kind, controls, &before, &after).unwrap();
            assert_eq!(
                read(kind, controls, &before),
                read(kind, controls, &back),
                "{kind:?}"
            );
            // Une fois remis, il n'y a plus rien à remettre.
            assert_eq!(
                transplant(kind, controls, &before, &back).unwrap(),
                back,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn other_settings_do_not_move() {
        let text = "[Pad1]\nType = DualShock2\nCross = Keyboard/K\nCross = SDL-0/JoyButton9\n[Pad2]\nCross = Keyboard/P\n";
        let new = write(
            Pcsx2,
            text,
            &PLAYSTATION[0],
            false,
            spell(Pcsx2, Input::Key(0x20)),
        )
        .unwrap();
        assert_eq!(
            lines(&new, "Pad1", "Cross"),
            ["SDL-0/JoyButton9", "Keyboard/Space"]
        );
        assert!(new.contains("Type = DualShock2") && new.ends_with("[Pad2]\nCross = Keyboard/P\n"));
        let slots = read(Pcsx2, PLAYSTATION, &new).unwrap();
        assert_eq!(
            slots[0],
            [
                Slot::Is(Input::Key(0x20)),
                Slot::Other("SDL-0/JoyButton9".into())
            ]
        );
    }

    /// Lignes écrites par les émulateurs eux-mêmes.
    #[test]
    fn reads_what_emulators_write() {
        let azahar = concat!(
            "[Controls]\r\nprofile=0\r\nprofiles\\1\\button_a\\default=true\r\n",
            r#"profiles\1\button_a="api:controller,button:1,engine:sdl,guid:0300b155c82d00000b31000000007200,maptype:guid+port,name:B / ●,port:0""#,
            "\r\n",
            r#"profiles\1\button_zl="api:controller,axis:4,direction:+,engine:sdl,guid:03,maptype:guid+port,name:Left Trigger,port:0,threshold:0.500000""#,
            "\r\n",
        );
        let slots = read(Azahar, N3DS, azahar).unwrap();
        assert_eq!(slots[0][1], Slot::Is(Input::Pad(EAST)));
        assert_eq!(slots[6][1], Slot::Is(Input::Pad(LT)));
        let new = write(
            Azahar,
            azahar,
            &N3DS[0],
            true,
            spell(Azahar, Input::Pad(SOUTH)),
        )
        .unwrap();
        assert!(new.contains("button_a\\default=false\r\n"));

        let melon =
            "[Instance0.Joystick]\nA = 1\nLeft = 1179647\n[Instance0.Keyboard]\nA = -2130706400\n";
        let slots = read(MelonDs, NDS, melon).unwrap();
        assert_eq!(
            slots[0],
            [Slot::Is(Input::Key(0xA1)), Slot::Is(Input::Pad(EAST))]
        );
        assert_eq!(slots[10][1], Slot::Is(Input::Pad(STICKS + 2)));

        // Nom court : il dépend de la ligne « Device ».
        let dolphin = "[GCPad1]\nDevice = XInput/0/Gamepad\nButtons/A = `Button A` | `DInput/0/Keyboard Mouse:Click 0`\n";
        let slots = read(Dolphin, GAMECUBE, dolphin).unwrap();
        assert_eq!(
            slots[0],
            [Slot::Is(Input::Key(1)), Slot::Is(Input::Pad(SOUTH))]
        );

        let psp = "[ControlMapping]\nCross = 1-62,20-96\nCircle = \nSquare = 20-99\n";
        let slots = read(Ppsspp, PSP, psp).unwrap();
        assert_eq!(
            slots[0],
            [Slot::Is(Input::Key(0x20)), Slot::Is(Input::Pad(SOUTH))]
        );
        assert_eq!(slots[1], [Slot::Empty, Slot::Empty]);
        // Une valeur vide ne déborde pas sur la ligne suivante.
        let new = write(Ppsspp, psp, &PSP[1], true, spell(Ppsspp, Input::Pad(EAST))).unwrap();
        assert_eq!(
            new,
            "[ControlMapping]\nCross = 1-62,20-96\nCircle = 20-97\nSquare = 20-99\n"
        );
    }

    #[test]
    fn azahar_stick_keys() {
        let up = |vk| {
            write(
                Azahar,
                "[Controls]\n",
                &N3DS[14],
                false,
                spell(Azahar, Input::Key(vk)),
            )
        };
        let text = up(0x26).unwrap();
        assert!(text.contains("up:code$016777235$1engine$0keyboard,down:engine$0null"));
    }

    #[test]
    fn ryujinx_pad_identifier() {
        let guid = [
            3, 0, 0xb1, 0x55, 0xc8, 0x2d, 0, 0, 0x0b, 0x31, 0, 0, 0, 0, 0x72, 0,
        ];
        assert_eq!(ryujinx_id(&guid), "0-00000003-2dc8-0000-0b31-000000007200");
    }

    #[test]
    fn capture_waits_for_release() {
        let mut capture = Capture::new(0);
        // Le clic d'ouverture est encore enfoncé.
        assert!(matches!(capture.step(&[1]), Captured::Waiting));
        assert!(matches!(capture.step(&[]), Captured::Waiting));
        assert!(matches!(capture.step(&[0x41]), Captured::Waiting));
        assert!(matches!(
            capture.step(&[]),
            Captured::Done(Input::Key(0x41))
        ));

        let mut capture = Capture::new(0);
        capture.step(&[]);
        capture.step(&[0x1B]);
        assert!(matches!(capture.step(&[]), Captured::Cancelled));
    }

    #[test]
    fn pad_buttons_swap() {
        for (kind, controls, text) in ALL {
            let text = match kind {
                Ryujinx => ryujinx_defaults(text, pad()).unwrap(),
                _ => defaults(kind, controls, text, true).unwrap(),
            };
            let slots = read(kind, controls, &text).unwrap();
            let (first, second) = (controls[0].pad, controls[1].pad);
            // Le premier bouton passe sur la place du second, et inversement.
            let text = assign(kind, controls, &slots, &text, second, Some(0)).unwrap();
            let slots = read(kind, controls, &text).unwrap();
            assert_eq!(on_pad(&slots, second), [0], "{kind:?}");
            assert_eq!(on_pad(&slots, first), [1], "{kind:?}");
            // « Rien » vide la place.
            let text = assign(kind, controls, &slots, &text, first, None).unwrap();
            let slots = read(kind, controls, &text).unwrap();
            assert!(on_pad(&slots, first).is_empty(), "{kind:?}");
            assert_eq!(on_pad(&slots, second), [0], "{kind:?}");
        }
    }
}

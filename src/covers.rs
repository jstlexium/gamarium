use crate::rom_icon;
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use image::imageops::FilterType;
use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use windows_sys::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, ReleaseDC,
};
use windows_sys::Win32::UI::Shell::SHDefExtractIconW;
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};

/// Mémoire graphique visée pour les images.
const MAX_BYTES: usize = 256 * 1024 * 1024;

/// Taille demandée pour une jaquette en nuances de gris.
pub const GREY: u32 = 599;

/// Une même image peut servir en vignette et en grand.
type Key = (PathBuf, u32);

struct Entry {
    /// None : en cours de chargement, ou illisible.
    texture: Option<TextureHandle>,
    last_used: u64,
}

/// Décode les images hors du fil de l'interface et ne garde que les plus récentes.
pub struct Covers {
    entries: HashMap<Key, Entry>,
    requests: Sender<Key>,
    images: Receiver<(Key, ColorImage)>,
}

impl Covers {
    pub fn new(ctx: Context) -> Self {
        let (requests, todo) = channel::<Key>();
        let (done, images) = channel();
        thread::spawn(move || {
            let mut stack = Vec::new();
            while let Some(key) = stack.pop().or_else(|| todo.recv().ok()) {
                // Dernier demandé, premier servi : ce qui est à l'écran passe avant le reste.
                stack.extend(todo.try_iter());
                if let Some(image) = decode(&key.0, key.1) {
                    if done.send((key, image)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
        });
        Self {
            entries: HashMap::new(),
            requests,
            images,
        }
    }

    pub fn get(&mut self, ctx: &Context, path: &Path, max_size: u32) -> Option<TextureHandle> {
        let frame = ctx.cumulative_frame_nr();
        let key = (path.to_path_buf(), max_size);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = frame;
            return entry.texture.clone();
        }
        let entry = Entry {
            texture: None,
            last_used: frame,
        };
        self.entries.insert(key.clone(), entry);
        let _ = self.requests.send(key);
        None
    }

    /// À appeler une fois par image affichée.
    pub fn update(&mut self, ctx: &Context) {
        for (key, image) in self.images.try_iter() {
            if let Some(entry) = self.entries.get_mut(&key) {
                let name = key.0.to_string_lossy();
                entry.texture = Some(ctx.load_texture(name, image, TextureOptions::LINEAR));
            }
        }
        let bytes = |e: &Entry| e.texture.as_ref().map_or(0, |t| t.byte_size());
        let mut total: usize = self.entries.values().map(bytes).sum();
        if total <= MAX_BYTES {
            return;
        }
        // Ce qui vient d'être affiché reste, même au-delà de la limite.
        let recent = ctx.cumulative_frame_nr().saturating_sub(2);
        let mut old: Vec<(u64, Key)> = self
            .entries
            .iter()
            .filter(|(_, e)| e.last_used < recent)
            .map(|(p, e)| (e.last_used, p.clone()))
            .collect();
        old.sort();
        for (_, path) in old {
            if total <= MAX_BYTES {
                break;
            }
            total -= self.entries.remove(&path).as_ref().map_or(0, bytes);
        }
    }
}

/// Image intégrée au programme.
pub fn embedded(bytes: &[u8]) -> Option<ColorImage> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, &image))
}

/// Fichier de Windows qui contient l'icône officielle de manette.
pub fn gamepad() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("SystemRoot")?).join("System32\\ddores.dll"))
}

/// Numéro de cette icône dans le fichier, négatif pour SHDefExtractIconW.
const GAMEPAD_ICON: i32 = -2207;

fn decode(path: &Path, max_size: u32) -> Option<ColorImage> {
    if path.ends_with("ddores.dll") {
        return exe_icon(path, GAMEPAD_ICON, max_size as usize);
    }
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return exe_icon(path, 0, max_size as usize);
    }
    if let Some(icon) = rom_icon::read(path) {
        return Some(icon);
    }
    let image = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let image = if image.width().max(image.height()) > max_size {
        image.resize(max_size, max_size, FilterType::Lanczos3)
    } else {
        image
    };
    let image = if max_size == GREY {
        image.grayscale()
    } else {
        image
    };
    let size = [image.width() as usize, image.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, &image.to_rgba8()))
}

fn exe_icon(path: &Path, index: i32, size: usize) -> Option<ColorImage> {
    let file: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut pixels = vec![0u8; size * size * 4];
    // SAFETY: `file` finit par un zéro, `pixels` a la taille décrite par `info`,
    // et chaque objet Windows obtenu est libéré une seule fois.
    let rows = unsafe {
        let mut icon = std::ptr::null_mut();
        let found = SHDefExtractIconW(
            file.as_ptr(),
            index,
            0,
            &mut icon,
            std::ptr::null_mut(),
            size as u32,
        );
        if found != 0 || icon.is_null() {
            return None;
        }
        let mut parts: ICONINFO = std::mem::zeroed();
        let mut rows = 0;
        if GetIconInfo(icon, &mut parts) != 0 {
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                biHeight: -(size as i32), // négatif : première ligne en haut
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let screen = GetDC(std::ptr::null_mut());
            rows = GetDIBits(
                screen,
                parts.hbmColor,
                0,
                size as u32,
                pixels.as_mut_ptr().cast(),
                &mut info,
                DIB_RGB_COLORS,
            );
            ReleaseDC(std::ptr::null_mut(), screen);
            DeleteObject(parts.hbmColor);
            DeleteObject(parts.hbmMask);
        }
        DestroyIcon(icon);
        rows
    };
    if rows == 0 {
        return None;
    }
    // shortcut: masque des vieilles icônes sans alpha ignoré, à lire si leurs coins noirs gênent.
    let opaque = pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0);
    for p in pixels.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        if opaque {
            p[3] = 255;
        }
    }
    Some(ColorImage::from_rgba_unmultiplied([size, size], &pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emulator_icons_are_readable() {
        for preset in &crate::emulation::PRESETS {
            let readable = embedded(preset.icon).is_some();
            assert_eq!(readable, preset.name != "DuckStation", "{}", preset.name);
        }
    }

    #[test]
    fn icon_from_exe() {
        let icon = exe_icon(Path::new("C:\\Windows\\explorer.exe"), 0, 48).unwrap();
        assert!(icon.pixels().iter().any(|p| p.a() > 0));
        assert!(exe_icon(Path::new("C:\\absent.exe"), 0, 48).is_none());
        assert!(decode(&gamepad().unwrap(), 48).is_some());
    }
}

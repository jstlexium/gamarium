use eframe::egui::{Color32, ColorImage};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Icône officielle rangée dans un jeu DS ou 3DS. None pour les autres consoles et les jeux chiffrés.
pub fn read(rom: &Path) -> Option<ColorImage> {
    let ext = rom.extension()?.to_string_lossy().to_lowercase();
    match ext.as_str() {
        "nds" | "dsi" | "srl" => ds(&mut File::open(rom).ok()?),
        "3ds" | "cci" | "cxi" => ctr(&mut File::open(rom).ok()?),
        _ => None,
    }
}

fn bytes<const N: usize>(file: &mut File, at: u64) -> Option<[u8; N]> {
    let mut data = [0; N];
    file.seek(SeekFrom::Start(at)).ok()?;
    file.read_exact(&mut data).ok()?;
    Some(data)
}

fn number(file: &mut File, at: u64) -> Option<u64> {
    Some(u32::from_le_bytes(bytes(file, at)?).into())
}

/// Valeur de `bits` bits ramenée entre 0 et 255.
fn channel(color: u16, shift: u32, bits: u32) -> u8 {
    let max = (1 << bits) - 1;
    ((u32::from(color >> shift) & max) * 255 / max) as u8
}

/// 32 × 32, blocs de 8 × 8, 16 couleurs dont la première est transparente.
fn ds(file: &mut File) -> Option<ColorImage> {
    let banner = number(file, 0x68)?;
    if banner == 0 {
        return None;
    }
    let tiles: [u8; 0x200] = bytes(file, banner + 0x20)?;
    let palette: [u8; 0x20] = bytes(file, banner + 0x220)?;
    let mut image = ColorImage::filled([32, 32], Color32::TRANSPARENT);
    for i in 0..32 * 32 {
        let color = usize::from(tiles[i / 2] >> (i % 2 * 4) & 15);
        if color > 0 {
            let c = u16::from_le_bytes([palette[color * 2], palette[color * 2 + 1]]);
            let (x, y) = (i / 64 % 4 * 8 + i % 8, i / 256 * 8 + i / 8 % 8);
            image[(x, y)] =
                Color32::from_rgb(channel(c, 0, 5), channel(c, 5, 5), channel(c, 10, 5));
        }
    }
    Some(image)
}

/// 48 × 48, blocs de 8 × 8 dont les pixels suivent une courbe en Z.
fn ctr(file: &mut File) -> Option<ColorImage> {
    const UNIT: u64 = 0x200;
    let game = match &bytes(file, 0x100)? {
        b"NCSD" => number(file, 0x120)? * UNIT,
        b"NCCH" => 0,
        _ => return None,
    };
    let exefs = game + number(file, game + 0x1A0)? * UNIT;
    let entry = (0..10)
        .map(|i| exefs + i * 16)
        .find(|at| bytes(file, *at) == Some(*b"icon\0\0\0\0"))?;
    let icon = exefs + UNIT + number(file, entry + 8)?;
    if &bytes(file, icon)? != b"SMDH" {
        return None;
    }
    let pixels: [u8; 48 * 48 * 2] = bytes(file, icon + 0x24C0)?;
    let mut image = ColorImage::filled([48, 48], Color32::TRANSPARENT);
    for (i, p) in pixels.as_chunks::<2>().0.iter().enumerate() {
        let bit = |n: usize| i >> n & 1;
        let x = i / 64 % 6 * 8 + (bit(0) | bit(2) << 1 | bit(4) << 2);
        let y = i / 384 * 8 + (bit(1) | bit(3) << 1 | bit(5) << 2);
        let c = u16::from_le_bytes(*p);
        image[(x, y)] = Color32::from_rgb(channel(c, 11, 5), channel(c, 5, 6), channel(c, 0, 5));
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::test_dir;
    use std::fs;

    #[test]
    fn icons_inside_roms() {
        let dir = test_dir("icones");
        let write = |name: &str, data: &[u8]| {
            fs::write(dir.join(name), data).unwrap();
            read(&dir.join(name))
        };

        let mut ds = vec![0; 0x1000];
        ds[0x68..0x6C].copy_from_slice(&0x400u32.to_le_bytes());
        ds[0x420 + 32 + 4] = 0x10; // 2e bloc, 2e ligne, 2e pixel : couleur 1
        ds[0x622..0x624].copy_from_slice(&0x001Fu16.to_le_bytes());
        let image = write("a.NDS", &ds).unwrap();
        assert_eq!(image[(9, 1)], Color32::RED);
        assert_eq!(image[(0, 0)], Color32::TRANSPARENT);
        assert!(write("vide.nds", &[0; 0x100]).is_none());

        let mut ctr = vec![0; 0x8000];
        ctr[0x100..0x104].copy_from_slice(b"NCSD");
        ctr[0x120] = 2; // jeu à 0x400
        ctr[0x5A0] = 1; // fichiers à 0x600
        ctr[0x610..0x614].copy_from_slice(b"icon");
        ctr[0x619] = 2; // icône à 0x600 + 0x200 + 0x200
        ctr[0xA00..0xA04].copy_from_slice(b"SMDH");
        let pixel = 0xA00 + 0x24C0 + (64 + 2) * 2; // 2e bloc, 2e ligne
        ctr[pixel..pixel + 2].copy_from_slice(&0x07E0u16.to_le_bytes());
        let image = write("a.3ds", &ctr).unwrap();
        assert_eq!(image[(8, 1)], Color32::GREEN);
        assert_eq!(image[(9, 0)], Color32::BLACK);
        ctr[0xA00] = 0; // chiffré : signature illisible
        assert!(write("b.3ds", &ctr).is_none());
        assert!(write("a.nsp", &ds).is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}

use std::{fs, path::PathBuf};

fn write_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn write_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

// Tauri's Windows resource compiler requires src-tauri/icons/icon.ico.
// Generate a small printer icon only when the project does not provide one.
fn ensure_windows_icon() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let icon_dir = manifest_dir.join("icons");
    let icon_path = icon_dir.join("icon.ico");

    if icon_path.is_file() {
        return;
    }

    if let Err(error) = fs::create_dir_all(&icon_dir) {
        panic!("Could not create Tauri icon directory: {error}");
    }

    const WIDTH: u32 = 32;
    const HEIGHT: u32 = 32;
    let mut image = Vec::with_capacity(22 + 40 + (WIDTH * HEIGHT * 4) as usize + (HEIGHT * 4) as usize);

    // ICO directory header and one 32x32, 32-bit image entry.
    write_u16(&mut image, 0);
    write_u16(&mut image, 1);
    write_u16(&mut image, 1);
    image.push(WIDTH as u8);
    image.push(HEIGHT as u8);
    image.push(0);
    image.push(0);
    write_u16(&mut image, 1);
    write_u16(&mut image, 32);
    write_u32(&mut image, 40 + WIDTH * HEIGHT * 4 + HEIGHT * 4);
    write_u32(&mut image, 22);

    // BITMAPINFOHEADER. ICO bitmap height includes the AND mask.
    write_u32(&mut image, 40);
    write_u32(&mut image, WIDTH);
    write_u32(&mut image, HEIGHT * 2);
    write_u16(&mut image, 1);
    write_u16(&mut image, 32);
    write_u32(&mut image, 0);
    write_u32(&mut image, WIDTH * HEIGHT * 4);
    write_u32(&mut image, 0);
    write_u32(&mut image, 0);
    write_u32(&mut image, 0);
    write_u32(&mut image, 0);

    // Bottom-up BGRA pixels: blue tile with a simple white printer glyph.
    for y in (0..HEIGHT).rev() {
        for x in 0..WIDTH {
            let printer_body = (7..25).contains(&x) && (10..23).contains(&y);
            let paper_top = (10..22).contains(&x) && (5..12).contains(&y);
            let paper_bottom = (10..22).contains(&x) && (19..27).contains(&y);
            let color = if printer_body || paper_top || paper_bottom {
                [255, 255, 255, 255]
            } else {
                [235, 99, 37, 255]
            };
            image.extend_from_slice(&color);
        }
    }

    // Fully opaque alpha pixels need no transparent-mask bits.
    image.resize(image.len() + (HEIGHT * 4) as usize, 0);

    if let Err(error) = fs::write(&icon_path, image) {
        panic!("Could not write required Windows icon {}: {error}", icon_path.display());
    }
}

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        ensure_windows_icon();
    }
    tauri_build::build()
}

//! `cargo run -p simulator -- <output-directory>` writes native-resolution
//! e-paper pixels and a two-column proof with the reference's panel colours.
use std::{env, error::Error, fs, io::BufWriter, path::Path};

use badge_ui::{HEIGHT, STRIDE, WIDTH, samples};
use png::{BitDepth, ColorType, Encoder};

fn save(
    path: &Path,
    width: usize,
    height: usize,
    color: ColorType,
    depth: BitDepth,
    data: &[u8],
) -> Result<(), png::EncodingError> {
    let mut encoder = Encoder::new(BufWriter::new(fs::File::create(path)?), width as u32, height as u32);
    encoder.set_color(color);
    encoder.set_depth(depth);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(data)?;
    writer.finish()?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let dir = env::args_os().nth(1).ok_or("usage: simulator <output-directory>")?;
    let dir = Path::new(&dir);
    fs::create_dir_all(dir)?;

    const MARGIN: usize = 16;
    const PANEL_X: usize = 2 * WIDTH + MARGIN;
    const PANEL_Y: usize = 2 * HEIGHT + MARGIN;
    const SHEET: usize = PANEL_X * 2 + MARGIN;
    const INKS: [[u8; 3]; 2] = [[22, 22, 24], [226, 227, 222]];
    let mut proof = Vec::new();
    let mut index = 0;
    let mut result = Ok(());
    samples::render(|name, frame| {
        if result.is_err() {
            return;
        }
        result = save(
            &dir.join(format!("{name}.png")),
            WIDTH,
            HEIGHT,
            ColorType::Grayscale,
            BitDepth::One,
            frame.bytes(),
        );
        let left = MARGIN + (index % 2) * PANEL_X;
        let top = MARGIN + (index / 2) * PANEL_Y;
        proof.resize(3 * SHEET * (top + PANEL_Y), 70);
        for (y, row) in frame.bytes().as_chunks::<STRIDE>().0.iter().enumerate() {
            let start = 3 * ((top + 2 * y) * SHEET + left);
            for x in 0..WIDTH {
                let color = INKS[((row[x / 8] >> (7 - x % 8)) & 1) as usize];
                let offset = start + x * 6;
                proof[offset..offset + 3].copy_from_slice(&color);
                proof[offset + 3..offset + 6].copy_from_slice(&color);
            }
            proof.copy_within(start..start + 6 * WIDTH, start + SHEET * 3);
        }
        index += 1;
    });
    result?;
    save(
        &dir.join("contact-sheet.png"),
        SHEET,
        proof.len() / (3 * SHEET),
        ColorType::Rgb,
        BitDepth::Eight,
        &proof,
    )?;
    Ok(())
}

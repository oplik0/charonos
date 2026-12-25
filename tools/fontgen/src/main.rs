//! Regenerate the checked-in assets from the workspace root:
//! `cargo run -p fontgen -- $(nix build nixpkgs#source-sans --no-link --print-out-paths) /path/to/lettering`
//! The first argument is Source Sans 3.052 (see assets/OFL.txt); the second
//! contains the Noeul Display TTF and its open, illuminated wordmark.
use std::{collections::BTreeMap, env, error::Error, fs, path::Path};

use freetype::{Library, face::LoadFlag};
use resvg::{tiny_skia, usvg};
use ttf_parser::{
    Face, GlyphId, Tag,
    gpos::{PairAdjustment, PositioningSubtable},
};

fn pack(data: &mut Vec<u8>, w: usize, h: usize, ink: impl Fn(usize, usize) -> bool) {
    let offset = data.len();
    data.resize(offset + (w * h).div_ceil(8), 0);
    for y in 0..h {
        for x in 0..w {
            if ink(x, y) {
                let i = y * w + x;
                data[offset + i / 8] |= 0x80 >> (i % 8);
            }
        }
    }
}

fn position(table: PairAdjustment, left: GlyphId, right: GlyphId) -> Option<i16> {
    let index = table.coverage().get(left)?;
    let (a, b) = match table {
        PairAdjustment::Format1 { sets, .. } => sets.get(index)?.get(right)?,
        PairAdjustment::Format2 { classes, matrix, .. } => {
            matrix.get((classes.0.get(left), classes.1.get(right)))?
        }
    };
    Some(a.x_advance + b.x_placement)
}

/// These fonts store their pairs in OpenType GPOS, not the legacy kern table
/// read by FT_Get_Kerning. Expand class pairs once, not for each pixel size.
fn kerning(face: &Face, chars: &[(char, GlyphId)]) -> Vec<Vec<(char, i16)>> {
    let gpos = face.tables().gpos.expect("GPOS");
    let feature = gpos.features.find(Tag::from_bytes(b"kern")).expect("kern");
    let mut lookups = Vec::new();
    for i in feature.lookup_indices {
        let lookup = gpos.lookups.get(i).unwrap();
        let mut pairs = Vec::new();
        for sub in lookup.subtables.into_iter::<PositioningSubtable>() {
            if let PositioningSubtable::Pair(pair) = sub {
                pairs.push(pair);
            }
        }
        lookups.push(pairs);
    }
    let mut rows = Vec::with_capacity(chars.len());
    for &(_, left) in chars {
        let mut row = Vec::new();
        for &(c, right) in chars {
            let amount: i16 = lookups
                .iter()
                .filter_map(|lookup| lookup.iter().find_map(|&sub| position(sub, left, right)))
                .sum();
            if amount != 0 {
                row.push((c, amount));
            }
        }
        rows.push(row);
    }
    rows
}

fn push_u16(dst: &mut Vec<u8>, value: usize) {
    dst.extend(u16::try_from(value).unwrap().to_be_bytes());
}

fn glyph(
    face: &freetype::Face,
    c: char,
    px: usize,
    records: &mut Vec<u8>,
    data: &mut Vec<u8>,
) -> Result<(), Box<dyn Error>> {
    push_u16(records, c as usize);
    push_u16(records, data.len());
    if c == '\0' {
        let w = px / 2;
        let h = px * 2 / 3;
        records.extend([1, h as u8, w as u8, h as u8, (w + 2) as u8]);
        pack(data, w, h, |x, y| x == 0 || y == 0 || x + 1 == w || y + 1 == h);
    } else {
        // FreeType's mono drop-out control preserves Noeul's sub-pixel strokes.
        face.load_char(c as usize, LoadFlag::RENDER | LoadFlag::TARGET_MONO | LoadFlag::FORCE_AUTOHINT)?;
        let slot = face.glyph();
        let mask = slot.bitmap();
        let w = usize::try_from(mask.width())?;
        let h = usize::try_from(mask.rows())?;
        let pitch = usize::try_from(mask.pitch())?;
        let advance = u8::try_from(slot.advance().x >> 6)?;
        assert!(advance > 0);
        records.extend([
            i8::try_from(slot.bitmap_left())? as u8,
            i8::try_from(slot.bitmap_top())? as u8,
            u8::try_from(w)?,
            u8::try_from(h)?,
            advance,
        ]);
        let bits = mask.buffer();
        pack(data, w, h, |x, y| bits[y * pitch + x / 8] & (0x80 >> (x % 8)) != 0);
    }
    Ok(())
}

fn family(
    library: &Library,
    path: &Path,
    out: &Path,
    name: &str,
    sizes: &[usize],
) -> Result<usize, Box<dyn Error>> {
    let raster = library.new_face(path, 0)?;
    let bytes = fs::read(path)?;
    let face = Face::parse(&bytes, 0)?;
    let mut chars = vec![('\0', GlyphId(0))];
    let latin = (' '..='~').chain('\u{a0}'..='ſ').chain("ȷẞ\u{2009}–—‘’‚“”„•…‹›€←→−".chars());
    chars.extend(latin.filter_map(|c| face.glyph_index(c).map(|id| (c, id))));
    assert!(chars.is_sorted());
    assert!(chars[95].0 == '~');
    let kern = kerning(&face, &chars);
    let mut total = 0;
    for &px in sizes {
        raster.set_pixel_sizes(0, px as u32)?;
        let mut records = Vec::new();
        let mut data = Vec::new();
        let mut rows = BTreeMap::new();
        push_u16(&mut records, chars.len());
        for (&(c, _), pairs) in chars.iter().zip(&kern) {
            glyph(&raster, c, px, &mut records, &mut data)?;
            // Accented letters tend to share the same row of kerning pairs.
            let mut row = Vec::new();
            for &(right, amount) in pairs {
                let dx = (amount as f32 * px as f32 / face.units_per_em() as f32).round() as i8;
                if dx != 0 {
                    push_u16(&mut row, right as usize);
                    row.push(dx as u8);
                }
            }
            let offset = if let Some(&offset) = rows.get(&row) {
                offset
            } else {
                let offset = data.len();
                data.push(u8::try_from(row.len() / 3)?);
                data.extend_from_slice(&row);
                rows.insert(row, offset);
                offset
            };
            push_u16(&mut records, offset);
        }
        records.append(&mut data);
        let file = format!("{name}-{px}.bin");
        fs::write(out.join(&file), &records)?;
        println!("{file}: {} glyphs, {} bytes", chars.len(), records.len());
        total += records.len();
    }
    Ok(total)
}

fn wordmark(path: &Path, out: &Path) -> Result<(), Box<dyn Error>> {
    let svg =
        usvg::Tree::from_data(&fs::read(path)?, &usvg::Options::default(), &usvg::Resolvers::default())?;
    const W: usize = 276;
    const H: usize = 82;
    const SCALE: usize = 4;
    let mut pixmap = tiny_skia::Pixmap::new((W * SCALE) as u32, (H * SCALE) as u32).unwrap();
    let transform = tiny_skia::Transform::from_scale(
        pixmap.width() as f32 / svg.size().width(),
        pixmap.height() as f32 / svg.size().height(),
    )
    .post_translate(0., 3.);
    resvg::render(&svg, transform, &mut pixmap.as_mut());
    let mut mask = [(0u8, 0u8); W * H];
    for (i, dst) in mask.iter_mut().enumerate() {
        let (mut alpha, mut green) = (0, 0);
        for dy in 0..SCALE {
            let start = (i / W * SCALE + dy) * W * SCALE + i % W * SCALE;
            for pixel in &pixmap.pixels()[start..start + SCALE] {
                alpha += pixel.alpha() as usize;
                green += pixel.green() as usize;
            }
        }
        *dst = ((alpha / SCALE.pow(2)) as u8, (green / SCALE.pow(2)) as u8);
    }
    let mut data = Vec::new();
    pack(&mut data, W, H, |x, y| {
        // Alpha keeps even the deep blue hairlines solid. Leave one clear
        // pixel around them before stippling the illuminated part of the halo.
        let (alpha, green) = mask[y * W + x];
        if alpha >= 128 {
            return true;
        }
        let noise =
            (52.9829189 * (0.06711056 * (x + 10) as f64 + 0.00583715 * (y + 4) as f64).fract()).fract();
        if f64::from(green.saturating_sub(4)) * 3.5 <= 255. * noise {
            return false;
        }
        (y.saturating_sub(1)..=(y + 1).min(H - 1))
            .all(|row| (x.saturating_sub(1)..=(x + 1).min(W - 1)).all(|col| mask[row * W + col].0 < 128))
    });
    fs::write(out.join("wordmark.bin"), &data)?;
    println!("Wordmark: {} bytes", data.len());
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let (Some(sans), Some(lettering), None) = (args.next(), args.next(), args.next()) else {
        return Err("usage: fontgen <source-sans-nix-output> <lettering-directory>".into());
    };
    let sans = Path::new(&sans).join("share/fonts/truetype");
    let lettering = Path::new(&lettering);
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/ui/assets");
    fs::create_dir_all(&out)?;
    let library = Library::init()?;
    let regular =
        family(&library, &sans.join("SourceSans3-Regular.ttf"), &out, "regular", &[14, 15, 16, 18])?;
    let semibold = family(&library, &sans.join("SourceSans3-Semibold.ttf"), &out, "semibold", &[16])?;
    let display = family(
        &library,
        &lettering.join("display/Opliko-Noeul-Display.ttf"),
        &out,
        "noeul",
        &[22, 26, 30, 36],
    )?;
    println!("Fonts: {} bytes", regular + semibold + display);
    wordmark(&lettering.join("optical/opliko-horizontal.svg"), &out)
}

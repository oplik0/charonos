use badge_ui::*;

fn white(f: &Frame, x: usize, y: usize) -> bool {
    f.bytes()[y * 37 + x / 8] & (0x80 >> (x % 8)) != 0
}

#[test]
fn wire_order_at_both_ends_of_a_row() {
    let mut f = Frame::new();
    f.fill_rect(-5, 0, 7, 2, true);
    f.hline(290, 0, i32::MAX, true);
    f.pixel(295, 0, false);
    f.dotted_rule(-3, 127, 9, true);
    let bytes: &[u8; 4736] = f.bytes();
    assert_eq!(bytes[0], 0b1100_0000);
    assert_eq!(bytes[36], 0b0011_1110);
    assert_eq!(bytes[37], 0b1100_0000);
    assert_eq!(bytes[127 * 37], 0b0101_0100);
}

#[test]
fn qr_switches_scale_without_clipping_the_quiet_zone() {
    let mut f = Frame::new();
    for (bytes, modules, scale) in [(106, 37, 3), (107, 41, 2), (271, 57, 2)] {
        let payload = "x".repeat(bytes);
        qr(&mut f, &Qr { label: "test", payload: &payload, white_ground: false });
        let start = (128 - modules * scale) / 2;
        let end = start + modules * scale;
        for y in 0..128 {
            for x in 0..128 {
                if !(start..end).contains(&x) || !(start..end).contains(&y) {
                    assert!(white(&f, 168 + x, y));
                }
            }
        }
        for y in 0..7 * scale {
            for x in 0..7 * scale {
                let border = (x / scale).min(y / scale).min(6 - x / scale).min(6 - y / scale);
                assert_eq!(white(&f, 168 + start + x, start + y), border == 1);
            }
        }
    }
}

#[test]
fn unsupported_characters_are_visible_but_latin_is_not_a_box() {
    for font in [
        Font::REGULAR_14,
        Font::REGULAR_15,
        Font::REGULAR_16,
        Font::REGULAR_18,
        Font::SEMIBOLD_16,
        Font::NOEUL_22,
        Font::NOEUL_26,
        Font::NOEUL_30,
        Font::NOEUL_36,
    ] {
        let mut missing = Frame::new();
        font.at(8, 40, 100).draw(&mut missing, "\u{10ffff}");
        assert!(missing.bytes().iter().any(|&b| b != 0));
        for c in "ĄĆĘŁŃÓŚŹŻąćęłńóśźżÄÖÜäöüß…·‘’“”„".chars() {
            let mut glyph = Frame::new();
            font.at(8, 40, 100).draw(&mut glyph, c.encode_utf8(&mut [0; 4]));
            assert!(glyph.bytes() != missing.bytes(), "missing glyph for {c}");
            assert!(glyph.bytes().iter().any(|&b| b != 0), "empty glyph for {c}");
        }
    }
}

#[test]
fn truncated_wrap_keeps_the_last_whole_scalar_and_ellipsis() {
    let font = Font::REGULAR_16;
    let width = font.measure("ŚĆ…");
    let mut actual = Frame::new();
    font.at(8, 20, width).wrap(&mut actual, "Ż\r\nŚĆWWW", 2, 20);
    let mut expected = Frame::new();
    font.at(8, 20, width).draw(&mut expected, "Ż");
    font.at(8, 40, width).draw(&mut expected, "ŚĆ…");
    assert!(expected.bytes() == actual.bytes());
}

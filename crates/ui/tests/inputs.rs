use badge_ui::*;
use proptest::{prelude::*, test_runner::RngSeed};

fn text() -> impl Strategy<Value = String> {
    let chars = prop_oneof![
        5 => any::<char>(),
        3 => prop::sample::select(vec![' ', 'W', 'i', 'ź', 'ß', '…', '‘', '\n', '\r', '\t', '\0', '\u{301}', '\u{2003}']),
    ];
    prop_oneof![
        5 => prop::collection::vec(chars, 0..160).prop_map(|v| v.into_iter().collect()),
        2 => (any::<char>(), 0..65537usize).prop_map(|(c, n)| c.to_string().repeat(n)),
        1 => Just(String::new()),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        rng_seed: RngSeed::Fixed(0x0c0d_e029),
        ..ProptestConfig::default()
    })]

    #[test]
    fn remote_text_stays_in_its_view(
        a in text(), b in text(), n in any::<u8>(), cursor in prop_oneof![0..48usize, any::<usize>()],
    ) {
        let mut f = Frame::new();
        let mut other = Frame::new();
        worn_name(&mut f, &WornName { name: &a, url: &b, battery: n });
        worn_name(&mut other, &WornName { name: "", url: "", battery: n });
        prop_assert_eq!(&f.bytes()[..88 * STRIDE], &other.bytes()[..88 * STRIDE]);
        let talks = [
            Talk { time: &a, title: &b, room: &a, starred: true },
            Talk { time: &b, title: &a, room: &b, starred: false },
        ];
        let time = ClockTime { hour: n % 24, minute: n % 60, twelve_hour: n % 2 == 0 };
        clock(&mut f, &Clock { time: Some(time), upcoming: &talks, battery: n });
        schedule(&mut f, &Schedule { day: n, talks: &talks, selected: usize::from(n % 2) });
        talk_detail(&mut f, &TalkDetail {
            talk: Talk { time: &a, title: &b, room: &a, starred: true },
            speakers: &a, description: &b, alarm_minutes: Some(u16::MAX), conflicts: &[&a, &b],
        });
        let ringing = TalkAlarm { title: &a, minutes: u16::MAX, room: &b, rise: n, inverted: false };
        talk_alarm(&mut f, &ringing);
        talk_alarm(&mut other, &TalkAlarm { inverted: true, ..ringing });
        prop_assert!(f.bytes().iter().zip(other.bytes()).all(|(&x, &y)| x == !y));
        alarm(&mut f, &Alarm { label: &a, time: &b, rise: n, inverted: true });
        vcard(&mut f, &VCard { name: &a, url: &b, payload: &a, white_ground: false });
        qr(&mut other, &Qr { label: &b, payload: &a, white_ground: true });
        // Changing the label, theme or whole screen must not touch the symbol.
        let rows = f.bytes().as_chunks::<STRIDE>().0;
        for (one, two) in rows.iter().zip(other.bytes().as_chunks::<STRIDE>().0) {
            prop_assert_eq!(&one[21..], &two[21..]);
        }
        let offer = IncomingCard { title: &b, name: &a, known: false, bytes: u32::MAX };
        incoming_card(&mut f, &offer);
        incoming_card(&mut other, &IncomingCard { name: &b, ..offer });
        prop_assert_eq!(&f.bytes()[89 * STRIDE..], &other.bytes()[89 * STRIDE..]);
        transfer(&mut f, &Transfer { title: &b, name: &a, status: TransferStatus::Failed(&b) });
        badge_picker(&mut f, &BadgePicker { title: &b, badges: &[Badge { name: &a, rssi: i8::MIN }], selected: 0 });
        received_cards(&mut f, &ReceivedCards { names: &[&a, &b], selected: cursor });
        settings(&mut f, &Settings { items: &[Setting { label: &a, value: &b }], selected: 0 });
        value_picker(&mut f, &ValuePicker { label: &a, options: &[&a, &b], selected: cursor, current: 1 });
        for kind in [EntryKind::Number, EntryKind::Text] {
            entry(&mut f, &Entry { label: &a, value: &b, cursor, kind, unit: &a });
        }
        key_help(&mut f, &KeyHelp { keys: &[KeyBinding { key: &a, action: &b }] });
        let before = *f.bytes();
        toast(&mut f, &Toast { message: &b });
        prop_assert_eq!(&before[..64 * STRIDE], &f.bytes()[..64 * STRIDE]);
    }

    #[test]
    fn clipped_runs_match_individual_pixels(
        ops in prop::collection::vec((0..4u8, -50..320i32, -20..145i32, -10..400i32, 0..18i32, any::<bool>()), 1..36)
    ) {
        let mut f = Frame::new();
        let mut pixels = Frame::new();
        for (op, x, y, width, height, white) in ops {
            match op {
                0 => f.hline(x, y, width, white),
                1 => f.fill_rect(x, y, width, height, white),
                2 => f.dotted_rule(x, y, width, white),
                _ => {
                    f.invert();
                    pixels.invert();
                    continue;
                }
            }
            for dy in 0..if op == 1 { height } else { 1 } {
                for dx in (0..width).step_by(if op == 2 { 2 } else { 1 }) {
                    pixels.pixel(x + dx, y + dy, white);
                }
            }
            prop_assert!(f.bytes() == pixels.bytes());
        }
    }
}

//! The simulator and the byte-for-byte regression proofs use the same scenes.
use crate::*;

const NAME: &str = "Jakub Bliźniuk";
const URL: &str = "opliko.dev";
const CARD: &str = "BEGIN:VCARD\r\nVERSION:4.0\r\nN:Bliźniuk;Jakub;;;\r\nFN:Jakub Bliźniuk\r\nURL:https://opliko.dev\r\nEND:VCARD\r\n";
const TITLE: &str = "Reading the silicon: bitstream archaeology at home";
const LATTICES: &str = "Lattices for the impatient";
const TALKS: &[Talk<'_>] = &[
    Talk { time: "13:30", title: "Soldering without fear", room: "Hall A", starred: false },
    Talk {
        time: "14:45",
        title: "Reading the silicon: bitstream archaeology",
        room: "Hall F",
        starred: true,
    },
    Talk { time: "16:00", title: LATTICES, room: "Hall G", starred: true },
    Talk { time: "17:15", title: "Radio from the balcony", room: "Hall B", starred: false },
];

pub fn render(mut emit: impl FnMut(&str, &Frame)) {
    let mut f = Frame::new();
    let name = WornName { name: NAME, url: URL, battery: 70 };
    worn_name(&mut f, &name);
    emit("name", &f);
    let time = ClockTime { hour: 14, minute: 28, twelve_hour: false };
    let upcoming = [Talk { title: TITLE, ..TALKS[1] }, Talk { ..TALKS[2] }];
    clock(&mut f, &Clock { time: Some(time), upcoming: &upcoming, battery: 70 });
    emit("clock", &f);
    let list = Schedule { day: 1, talks: TALKS, selected: 1 };
    schedule(&mut f, &list);
    emit("schedule", &f);
    let alarm_view = TalkAlarm { title: TITLE, minutes: 10, room: "Hall F", rise: 100, inverted: false };
    talk_alarm(&mut f, &alarm_view);
    emit("talk-alarm", &f);
    vcard(&mut f, &VCard { name: NAME, url: URL, payload: CARD, white_ground: false });
    emit("vcard", &f);
    pairing(&mut f, &Pairing { code: 482_913 });
    emit("pairing", &f);
    light(&mut f, &Light { level: 4, battery: 70, charging: false });
    emit("light", &f);
    let items = [
        Setting { label: "Light", value: "4" },
        Setting { label: "Bluetooth", value: "While open" },
        Setting { label: "Alarms", value: "10 min before" },
        Setting { label: "Time", value: "Warsaw" },
        Setting { label: "Name screen", value: "opliko" },
    ];
    settings(&mut f, &Settings { items: &items, selected: 0 });
    emit("settings", &f);

    worn_name(&mut f, &WornName { battery: 15, ..name });
    emit("name-low", &f);
    light(&mut f, &Light { level: 1, battery: 35, charging: true });
    emit("charging", &f);
    clock(&mut f, &Clock { time: None, upcoming: TALKS, battery: 60 });
    emit("clock-unset", &f);
    let time = ClockTime { hour: 21, minute: 6, twelve_hour: true };
    clock(&mut f, &Clock { time: Some(time), upcoming: &[], battery: 40 });
    emit("clock-empty", &f);
    let talk = Talk { time: "14:45", title: TITLE, room: "Hall F", starred: true };
    talk_detail(
        &mut f,
        &TalkDetail {
            talk,
            speakers: "Jo Müller · Łucja Adamczyk",
            description: "",
            alarm_minutes: Some(10),
            conflicts: &[LATTICES],
        },
    );
    emit("talk-conflict", &f);
    let talk = Talk { time: "13:30", title: "Soldering without fear", room: "Hall A", starred: false };
    talk_detail(
        &mut f,
        &TalkDetail {
            talk,
            speakers: "",
            description: "Get to know your iron, pick the right tip and fix a broken trace on a tiny board. Bring a board from the workshop.",
            alarm_minutes: None,
            conflicts: &[],
        },
    );
    emit("talk-detail", &f);
    talk_alarm(&mut f, &TalkAlarm { inverted: true, ..alarm_view });
    emit("talk-alarm-inverted", &f);
    let ordinary = Alarm { label: "Wake up", time: "08:30", rise: 100, inverted: false };
    alarm(&mut f, &ordinary);
    emit("alarm", &f);
    alarm(&mut f, &Alarm { inverted: true, rise: 35, ..ordinary });
    emit("alarm-rising", &f);
    qr(&mut f, &Qr { label: "Website", payload: "https://opliko.dev", white_ground: false });
    emit("qr", &f);
    qr(
        &mut f,
        &Qr {
            label: "Workshop address",
            payload: "https://example.org/events/2026/december/workshop/how-to-embrace-the-night-sky?language=de&venue=hall-a&start=1330",
            white_ground: true,
        },
    );
    emit("qr-white", &f);
    incoming_card(&mut f, &IncomingCard { title: "Accept card?", name: "Renée", known: true, bytes: 130 });
    emit("incoming-known", &f);
    incoming_card(
        &mut f,
        &IncomingCard {
            title: "Accept favourites?", name: "Żółty mikrokomputer", known: false, bytes: 282
        },
    );
    emit("incoming-unverified", &f);
    question(&mut f, &Question { title: "Sign?", detail: "The computer wants a signature" });
    emit("question", &f);
    transfer(&mut f, &Transfer { title: "Sending", name: "Renée", status: TransferStatus::Progress(60) });
    emit("transfer", &f);
    transfer(&mut f, &Transfer { title: "Card saved", name: "Renée", status: TransferStatus::Done });
    emit("transfer-done", &f);
    transfer(
        &mut f,
        &Transfer { title: "Failed", name: "Renée", status: TransferStatus::Failed("Connection lost") },
    );
    emit("transfer-failed", &f);
    let badges = [
        Badge { name: "Köln", rssi: -45 },
        Badge { name: "Renée", rssi: -58 },
        Badge { name: "Żółty mikrokomputer", rssi: -73 },
    ];
    badge_picker(&mut f, &BadgePicker { title: "Send card to", badges: &badges, selected: 1 });
    emit("badge-picker", &f);
    received_cards(
        &mut f,
        &ReceivedCards { names: &["Ægir", "Małgorzata", "Renée", "Klaus Weiß"], selected: 2 },
    );
    emit("received-cards", &f);
    value_picker(
        &mut f,
        &ValuePicker {
            label: "Bluetooth",
            options: &["Off", "While open", "Always while awake"],
            selected: 2,
            current: 1,
        },
    );
    emit("value-picker", &f);
    entry(&mut f, &Entry { label: "Name", value: NAME, cursor: 9, kind: EntryKind::Text, unit: "" });
    emit("text-entry", &f);
    entry(
        &mut f,
        &Entry {
            label: "Default alarm",
            value: "15",
            cursor: 2,
            kind: EntryKind::Number,
            unit: "minutes before",
        },
    );
    emit("number-entry", &f);
    schedule(&mut f, &list);
    let keys = [
        KeyBinding { key: "2", action: "Previous" },
        KeyBinding { key: "8", action: "Next" },
        KeyBinding { key: "4", action: "Day before" },
        KeyBinding { key: "6", action: "Day after" },
        KeyBinding { key: "5", action: "Star talk" },
        KeyBinding { key: "0", action: "Alarm" },
        KeyBinding { key: "Y", action: "Open talk" },
        KeyBinding { key: "N", action: "Back" },
        KeyBinding { key: "Hold 0", action: "Light" },
        KeyBinding { key: "Hold 3", action: "Help" },
    ];
    key_help(&mut f, &KeyHelp { keys: &keys });
    emit("key-help", &f);
    worn_name(&mut f, &name);
    toast(&mut f, &Toast { message: "Card saved" });
    emit("toast", &f);
}

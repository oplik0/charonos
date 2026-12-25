# Rust OS for the CDC Badge

25 Dec 2026 · @opliko

## Recommendation

Start from [rugart](https://gitlab.com/roosemberth/rugart), and treat [cdc-badge-os](https://github.com/krim404/cdc-badge-os) as the specification to stay compatible with. Port its badge-to-badge transfer and vCard exchange first.

| Candidate | What it gives you | Verdict |
| --- | --- | --- |
| rugart | 1,171 lines of `no_std` Rust on esp-hal and Embassy: working USB serial, a CCID reader and a smartcard router. No display, keypad, radio or power code. | Fork it |
| cdc-badge-os | About 168,000 lines of C++ on ESP-IDF, with written protocol specs and host tests. | Port protocols, not code structure |
| [congress plugin](https://github.com/krim404/cdc-badge-plugins/tree/main/plugins/congress) | A Rust schedule app with iCal parsing, favourites, conflicts and per-talk alarms. | Lift its pure modules |
| A theme or plugin on cdc-badge-os | Fastest route to a schedule, but the lock screen and menus belong to the firmware. | Doesn’t meet the Rust or styling goals |

The congress plugin saves the most work. Its `schedule`, `mine`, `friends` and `core` modules touch the plugin SDK in only a few places, mostly constants.

The combined firmware is GPLv3. Leave out the CCID files in cdc-badge-os, which are AGPL; rugart already has its own.

For 40C3 (27–30 December), run cdc-badge-os with the congress plugin. It covers the schedule and talk alarms today, and using it for four days will show which screens matter.

## Look

The opliko.dev style survives at 296×128 in pure black and white. Black ground also suits the black PCB, so the screen edge nearly disappears.

![Image: Eight badge screens at 296×128: worn name, clock with next talk, schedule, talk alarm, vCard QR code, pairing code, light and battery, settings](./cdc-badge-look.png)

These are rendered from your own fonts and wordmark at the panel’s resolution, enlarged without smoothing. Left to right, top to bottom: worn name, clock with the next talk, schedule, talk alarm, vCard, pairing code, light and battery, and settings. The talks are invented.

- **Pluto’s rim is the one graphic element.** It is a crisp line that thins away from the light, with a stippled haze outside it. Drawing it procedurally costs no flash.
- **The light has a job.** On the clock screen the bright side sits where the hour hand would point. On an alarm the disc rises from the bottom edge.
- **Two typefaces, as on the site.** Source Sans from 14 px for everything you read, Opliko Noeul Display from 22 px for times, names and chapter titles. Both have full Polish diacritics.
- **No key hints on screen.** The keys are printed on the board, so the stock `[Y] OK [N] Back` footers go. Holding 3 shows what the keys do on the current screen, and holding 0 opens light and battery.
- **QR codes are always dark on white.** A small vCard fits at 3 px per module, about 0.7 mm. Above 106 bytes it drops to 2 px, so keep the QR card to name, URL and one contact.

Inverted e-paper may ghost more than black on white, so test that on the real panel first. Keep the same screens in black on white as a setting.

## Compatibility

The goal is that a stock cdc-badge-os badge can swap vCards with yours in both directions and not notice a difference. That needs [message transfer](https://krim404.github.io/cdc-badge-os/dev/proto/message-transfer/) and [vCard](https://krim404.github.io/cdc-badge-os/dev/proto/vcard/), ported together.

### What must match

| Layer | Requirement |
| --- | --- |
| Discovery | Advertise service `CDC50001-B0A7-4E3D-9C82-5A6F1B3E9D2C` and the complete local name, from the fixed public address |
| Characteristics | Control `CDC50002` (write), Status `CDC50003` (notify), Data `CDC50004` (encrypted write) |
| Offer | Version 1, little-endian: opcode, version, `u32` length, MIME length, name length, MIME, name |
| Data | Chunks with a 2-byte header, then a complete frame carrying a CRC32. Reserved bytes must be 0 |
| Limits | 4,096-byte payload, 63-byte MIME type, 31-byte name |
| Pairing | LE Secure Connections with numeric comparison, started only after the receiver accepts |
| vCard | MIME `text/vcard`, exactly one vCard 4.0, `BEGIN` then `VERSION:4.0` on the first two lines, `FN` present, 768 bytes at most |

### What to port, in order

1. Frame encoding and decoding, with bounds checks before any use.
2. The vCard parser and store: 100 received cards, duplicates stored once, unknown lines preserved.
3. Receiving: consent prompt, pairing code, reassembly, CRC check, delivery.
4. Sending: scan, peer picker, offer, stream.
5. Abuse limits: 5 prompts per 30 seconds, plus the 20-second quiet period that doubles after each decline.
6. Known badges: 32 stored bonds, so a second transfer needs no code. Keep them separate from phone bonds.

Leave out session peers, plugin handlers and the 30-second background search while asleep. None of them is needed for a stock badge to exchange cards with an awake one.

### Rust BLE stack

TrouBLE supports numeric comparison in both roles. Use `trouble-host` 0.7 with `esp-radio` 1.0.0-rc.0: the newer `trouble-host` 0.8 needs a different `bt-hci` version and won’t fit that radio crate.

One behaviour needs a test on hardware. When TrouBLE sends, it always asks to exchange identity keys, while stock badges offer only encryption keys. Reading the source, the stock side should trim the request, but nobody has shown the two pairing.

### Testing with one badge

A Linux laptop can be the second device. TrouBLE runs on the laptop’s own Bluetooth adapter, so the same Rust protocol code can talk to your badge while it still runs stock firmware.

1. **Laptop against the stock badge.** Send a card each way and confirm the pairing code on both. This answers the identity-key question before any firmware exists.
2. **Against the stock C++ on a PC.** The cdc-badge-os [host test](https://github.com/krim404/cdc-badge-os/tree/release/test/host/test_msg_transfer_link) compiles the real `MessageTransfer.cpp` with a fake Bluetooth controller. Use it for aborts, bad frames and limits.
3. **Your firmware against the laptop.** The laptop now plays the stock badge.
4. **Real badges at congress.** Record every frame, state change and failure reason in a small on-badge log, and dump it over USB. Then a failed swap with a stranger can still be fixed afterwards.

The laptop test needs the adapter taken down in BlueZ first, plus `CAP_NET_ADMIN`. The crates resolve together: `trouble-host` 0.7, `bt-hci` 0.9 and `bt-hci-linux` 0.2.

### Smaller compatibility wins

- **Shared favourites:** the congress plugin swaps them as `application/x-cdc-congress-favs`, over the same transfer. The format is a short binary list, already in Rust.
- **Serial commands:** keep the `ALARM` syntax and the congress `fav`, `alarm` and `list` commands so existing scripts work.
- **Secure element:** follow the stock [slot map](https://krim404.github.io/cdc-badge-os/dev/adr/0003-tropic01-slot-allocation/) if you ever store keys.
- **WASM plugins:** skip. The host API has 161 functions, which would turn this into a rewrite of cdc-badge-os.

## Architecture

Keep everything that isn’t hardware in shared crates, so screens, alarms and the transfer protocol can be tested without flashing.

*Diagram: Most of the code runs and tests on a PC (Workspace layout · which code needs a badge)*

+ Runs only on the badge
  + Firmware · Embassy tasks: UI, alarms, radio, USB, power · Grown from rugart
  + Board · Display, keypad, charger, frontlight, storage, secure element
+ Runs only on a PC
  + Desktop tools · Simulator window · Schedule and card loader · Tests against stock C++
+ Shared no\_std crates, no hardware access
  + UI · Screens draw to a 296×128 1-bit buffer · Rim, fonts, QR codes · Checked by image snapshots
  + Core · Time zones and alarms · Schedule, stars, conflicts · Lifted from the congress plugin
  + Protocol · Message-transfer frames and state machines · vCard parser and rules · Ported from cdc-badge-os
+ Firmware → Board
+ Firmware → Shared no\_std crates, no hardware access
+ Desktop tools → Shared no\_std crates, no hardware access

The protocol crate holds no Bluetooth calls. It takes events in and returns actions, so the same state machine runs against TrouBLE on the badge and against the stock C++ in a test.

Use two firmware slots in the 16 MB flash, so a bad update can fall back to the previous one. The stock layout has only one.

## Features

### Schedule

- Store every conference in one compact format, whatever the source. Start with iCal, which CCC publishes, then add pretalx and frab exports.
- Import over USB first, with a small desktop tool. Wi-Fi fetching comes later, because TLS in `no_std` Rust is unproven here.
- Key talks by their event UID, so a refresh that moves a talk also moves its star and alarm. Show what changed after each refresh.
- Warn when two starred talks overlap.

### Alarms

- One alarm service owns both ordinary alarms and talk alarms, as in cdc-badge-os.
- A talk alarm is a lead time before the start, picked when you star the talk. The default is 10 minutes.
- Snooze is 5 minutes, an unanswered ordinary alarm stops after 5 minutes, and an alarm up to 10 minutes late still rings. These match the stock behaviour.
- The board has no buzzer or vibration motor, so an alarm is only the frontlight. Make up for it: blink at full brightness whatever the light setting, invert the screen, and repeat every 2 minutes until a key is pressed or the talk starts.

### Time

- There is no 32 kHz crystal, so the clock drifts while asleep. Recalibrate against the main crystal at every wake, and aim for under a minute of drift a day.
- Ship mode and a flat battery lose the time. Set it from USB, by hand, or over Wi-Fi with NTP.
- Until the time is set, show no clock and refuse alarms.

### Cards and QR codes

- One full vCard for Bluetooth and a trimmed one for the QR code.
- Number keys switch between QR codes: contact, website, Signal, and any text you load over USB.
- Received cards show as a list, and each can be shown again as a QR code to move it to a phone.

### Battery

- The clock screen always shows a small disc that fills with the charge. The worn name screen shows it only below 20%.
- Holding 0 on any screen opens light and battery together, with the percentage in figures.
- The BQ25895 measures battery voltage in 20 mV steps. Take the reading with the radio and frontlight off, average a few, and convert it with a LiPo discharge curve. Stock firmware uses a straight line from 3.2 V to 4.2 V, which is a poor fit for a LiPo.
- Percentage from voltage is an estimate, so round it to 5%. While charging, show the charging state, because the voltage reads high.
- Follow the stock cut-offs: warn below 3.55 V, sleep below 3.45 V, and disconnect the battery below 3.34 V.

### Settings

| Setting | Choices |
| --- | --- |
| Light | Off and 10 levels, plus how long it stays on after a key press |
| Bluetooth | Off, only while the card screen is open, or always while awake |
| Alarms | Default lead time, snooze length, blink brightness |
| Time | Zone, 12 or 24 hours, set by hand, or sync |
| Name screen | Which screen shows when idle, and after how long |
| Display | Black or white ground, and clean the screen now |
| Card | Which fields go in the QR code and in the Bluetooth card |
| Known badges | List and forget |
| Security | PIN, smartcard and erase keys, added with step 6 |
| System | Version, battery details, power off, bootloader |

The frontlight draws about 60 mA at full brightness, which alone would empty the battery in 20 hours. Default to a low level that turns off after 10 seconds.

### PIN

- There is no lock screen. Name, card, QR codes, schedule, alarms and everyday settings always open directly.
- A PIN guards only secrets: using, adding or erasing a smartcard key, and the Security settings. It arrives with step 6, so earlier builds never mention it.
- Accepting a card needs a key press, not a PIN.
- Let TROPIC01 limit the guesses. Its MAC-and-destroy command suits this and the Rust driver supports it. A counter in the ESP32’s flash can be rewound by anyone who reflashes the badge.

## Hardware rules

The charger settings come first: the defaults charge at 2,048 mA, which the badge’s own documentation says would damage the bundled 1,200 mAh battery. rugart doesn’t set them.

| Part | Pins or address | Rule |
| --- | --- | --- |
| BQ25895 charger | I²C0 (SDA 17, SCL 18), `0x6A`, IRQ 39 | On every boot, set 512 mA fast charge and 3.3 V minimum system voltage, and turn off D+/D− detection. Rewrite periodically: cdc-badge-os does so every 10 s |
| TCA9535 keypad | I²C0, `0x20`, IRQ 1 | Keys 0–7 on port 0; 8, 9, YES and NO on port 1 |
| SSD1680 display | SPI (SCLK 12, MOSI 13), CS 41, DC 45, RST 46, BUSY 42 | Shares SPI with the secure element, so use one bus lock |
| Frontlight | 8 | PWM through a MOSFET |
| TROPIC01 | Same SPI, MISO 11, CS 10, IRQ 38 | Never write R-Config. Send it to sleep only on chip firmware 2.2.0 or newer; older firmware can raise a false alarm that locks it |
| SAO port | I²C1 (47, 48), GPIO 15 and 16 | Unused in this plan |
| Grove port | GPIO 2 and 3 | The hardware docs say 1 and 2; the PCB file says 2 and 3 |

### Display refresh

Use 0.3 s partial refreshes everywhere, one fast refresh after 50 of them, and a full one after 10 fast ones. That is the stock policy.

The panel is rated for 1,000,000 refreshes, and a clock that updates every minute would use those up in 694 days. Update the minutes only on the clock screen, and leave the worn name screen static.

### Power

- Asleep, the secure element dominates: 0.95 mA against 0.24 mA for the ESP32-S3 in light sleep.
- Listening on Wi-Fi draws about 95 mA, which would empty the battery in roughly 12 hours. Keep radios off except during a sync, a card swap, or while discoverable.
- esp-hal 1.3 supports light sleep on the ESP32-S3, including powering the CPU down.

## Build order

Each step ends in something you can wear or test.

1. **Pairing check.** Leave stock firmware on the badge and swap a card with a Rust program on a Linux laptop.
   - Done when cards pass both ways and the pairing codes match.
2. **Safe board.** Fork rugart, move it to esp-hal 1.3, and add charger setup, keypad, display, frontlight with brightness, and battery level.
   - Done when the name screen shows, every key logs, the charger reads back 512 mA, and holding 0 changes the light.
   - Test inverted ghosting and measure sleep drift here, because both can change the design.
3. **Card swap.** Add storage, own card and its QR code, then message transfer and received cards.
   - Done when cards pass both ways with the laptop, first with a code and then without one. Real badges confirm it at congress.
4. **Everyday badge.** Add the clock, alarms, the settings menu and USB loading.
   - Done when an alarm rings on time after a night asleep and settings survive a power-off.
5. **Schedule.** Bring over the congress modules, then add stars, talk alarms, conflicts and favourite swapping.
   - Done when the 40C3 calendar loads and a moved talk moves its alarm.
6. **Smartcard and PIN, optional.** Finish rugart’s PIV work with TROPIC01, or adapt Nitrokey’s [piv-authenticator](https://github.com/nitrokey/piv-authenticator).
   - Done when OpenSC recognises the card and wrong PINs run out in the chip.
7. **Wi-Fi.** Add NTP and schedule refresh on demand.
   - Done when a refresh works at a venue and the radio is off afterwards.

UI work can run alongside from day one, because the screens draw in a desktop window from the same code.

## Risks and open questions

| Risk | Response |
| --- | --- |
| TrouBLE and stock badges fail to pair | Step 1 tests this from a laptop. If it fails, fix it in TrouBLE before building on it |
| `esp-radio` 1.0 is still a release candidate | Pin exact versions and keep the radio behind one task |
| Switching firmware wipes stored data | Export a backup first. Stock firmware runs a full wipe on a fresh or changed badge, secure element included |
| rugart’s USB ID imitates a Gemalto reader | Fine for your own badge. Use a different ID in public builds |
| Espressif’s radio blobs inside a GPLv3 firmware | cdc-badge-os has the same tension. Settle it before publishing binaries |

One choice is still open:

- **What is it called?** Charon would fit: Pluto’s moon, always showing it the same face.

## Sources

Pins come from the KiCad board file. Crate versions were checked on 25 December 2026: they resolve together, but nothing has been compiled or run on a badge.

- [CDC Badge hardware](https://github.com/riatlabs/cdc-badge), its [firmware checklist](https://github.com/riatlabs/cdc-badge/blob/main/docs/firmware-checklist.md) and [design choices](https://github.com/riatlabs/cdc-badge/blob/main/docs/design-choices.md)
- cdc-badge-os: [message transfer](https://krim404.github.io/cdc-badge-os/dev/proto/message-transfer/), [vCard](https://krim404.github.io/cdc-badge-os/dev/proto/vcard/), [alarms](https://krim404.github.io/cdc-badge-os/guide/alarms/), [refresh policy](https://krim404.github.io/cdc-badge-os/dev/adr/0014-epaper-refresh-escalation/) and [secure element](https://krim404.github.io/cdc-badge-os/dev/secure-element/)
- [Display panel, GDEY029T94-FL03](https://www.good-display.com/product/346.html)
- [esp-hal and esp-radio](https://github.com/esp-rs/esp-hal), [TrouBLE](https://github.com/embassy-rs/trouble) and the [TROPIC01 Rust driver](https://github.com/tropicsquare/libtropic-rs)
- [40C3 dates](https://events.ccc.de/en/category/40c3/)

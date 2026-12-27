# Charon Companion App

A Tauri v2 mobile & desktop companion app for Charon OS on the CDC Badge. It shares `badge-core` and `badge-proto` directly with the badge firmware and talks to the badge over an authenticated BLE GATT companion service (`CDC51001-B0A7-4E3D-9C82-5A6F1B3E9D2C`), keeping badge-to-badge vCard compatibility (`CDC50001-...`) untouched.

## Features

- **Time & Timezone**: inspect badge clock drift and sync phone UTC time + badge time zone in one tap.
- **Own vCard 4.0 & Custom QR Codes (Keys 4–9)**: full 14-field editor + raw `.vcf` import/export validated by `badge-proto::vcard`, plus per-key QR slots 4–9.
- **Received vCards**: pull received cards from the badge, search, export `.vcf` to phone contacts, add cards, or delete slots.
- **Conference Schedules & Starred Talks**: fetch iCal / frab JSON / pretalx JSON from a URL or local file, pack it into Charon's compact binary `CHSC` format via `badge-core`, push over BLE with progress & change diff, browse by day with overlap warnings, and toggle stars & talk alarms.
- **Schedule → My schedule**: view starred talks across all days, or open a Chaosflix JSON favorites export from 40C3 Schedule even while disconnected. To sync, load the conference timetable on the badge first. Review the matches, then **Add** to keep existing stars or **Replace** for a fresh full export. Replace removes omitted stars and their talk alarms, not the timetable. Unmatched talks are listed and skipped. New stars have no alarm; existing favorites keep theirs.
- **Alarms**: list ordinary & talk alarms, add/edit/enable/disable/delete/clear alarms.
- **Badge Settings**: frontlight, timeout, Bluetooth mode, talk alarm defaults, snooze, blink level, time zone, 12/24h, idle screen/timeout, black/white ground, QR vs Bluetooth card field visibility matrix, Wi-Fi credentials, and schedule source URL.

## Pairing with your badge

1. Flash the updated Charon firmware (`firmware/`).
2. On the badge, press **8** (**Settings**) → **Phone** → **Pair new phone**.
3. Open Charon Companion, tap **Scan BLE**, select your badge, and tap **Connect**.
4. Confirm the 6-digit numeric comparison code on both the badge (**YES**) and your phone.
5. The badge saves the phone bond (including IRK for rotating phone BLE addresses) separately from badge-to-badge bonds. Future syncs reconnect automatically whenever badge Bluetooth is awake.

## Development & Building

Enter the app dev shell (provides Node, pnpm, `cargo-tauri`, GTK/WebKit/DBus/OpenSSL):

```bash
nix develop .#app
cd app
pnpm install
```

### Desktop preview (Linux / macOS / Windows)

```bash
pnpm tauri dev
```

### Android

The `android` shell has the SDK, the NDK and Rust for Android, so nothing else needs to be installed:

```bash
nix develop ..#android
pnpm install
pnpm tauri android dev                                  # run on a phone connected with adb
pnpm tauri android build --debug --apk --target aarch64 # an APK you can install
```

A release build is unsigned. The signed APKs come from [GitHub releases](../README.md#releases), and Android does not install one over a build with another key.

`src-tauri/gen/android` is part of the repository, because it holds the launcher icon and the look of the system bars.

### iOS (on macOS with Xcode)

```bash
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
pnpm tauri ios init
pnpm tauri ios dev
```

Add `NSBluetoothAlwaysUsageDescription` to `src-tauri/gen/apple/*/Info.plist` and link `CoreBluetooth.framework` in Xcode.

# Charon

Firmware in Rust for the [CDC Badge](https://github.com/riatlabs/cdc-badge): an ESP32-S3 with a 296×128 e-paper display, a keypad and a TROPIC01 secure element.

- Your name, a clock and QR codes with your contact details
- vCards and favourite talks over Bluetooth, to and from badges with the [stock firmware](https://github.com/krim404/cdc-badge-os)
- The congress schedule from iCal, frab or pretalx, over USB or Wi-Fi, with stars, conflicts and alarms that follow a talk when it moves
- A PIV smartcard for SSH and PKCS#11

[`Rust OS for the CDC Badge.md`](Rust%20OS%20for%20the%20CDC%20Badge.md) explains the design.

## Install

Every build of `main` is a [release](https://github.com/oplik0/charonos/releases) with the firmware and the Android app.

- **App:** add `https://github.com/oplik0/charonos` to Obtainium. While the repository is private, Obtainium needs a GitHub token with read access to it.
- **Firmware:** put the badge into download mode with `charonctl run BOOTLOADER`, or by connecting GPIO0 to ground while you plug it in. Then flash it:

  ```sh
  esptool --chip esp32s3 --port /dev/serial/by-id/usb-Espressif* --after watchdog-reset write-flash 0x0 charon-firmware.bin
  ```

## Build and flash

With Nix, nothing else needs to be installed:

```sh
cd firmware
nix develop .. -c cargo build --release
nix develop .. -c cargo run --release     # builds, then flashes the badge on USB
```

If the badge does not run Charon yet, connect GPIO0 to ground while you plug it in.

Charon has its own partition table. To go back, flash all three images of a stock release at the offsets it names. Do not expect either direction to keep your data.

`--features debug-console` adds commands that press keys and read the screen over USB. Do not wear such a build: anyone with a cable can use it.

## Keys

| Key | On any home screen (name, clock or card) |
| --- | --- |
| 1, 2 | Name, clock |
| 3, 9 | Schedule, my talks |
| 4, 5, 6 | My card as QR code, send it, received cards |
| 7, 8 | Alarms, settings |

From home, NO shows your name. Press 4 or YES to browse QR codes, even when your card is already on the home screen. In the browser, 1 shows your contact, 2 your website, 3 Signal and 4–9 your saved codes. NO returns to the contact, then to the home screen you came from.

In lists, 2 and 8 move, YES opens and NO goes back. Hold NO to return to your configured home screen, 3 for key help or 0 for light and battery.

## From a computer

```sh
nix develop -c cargo run --release -p charonctl -- time
nix develop -c cargo run --release -p charonctl -- card me.vcf
nix develop -c cargo run --release -p charonctl -- schedule https://example.org/schedule.ics
```

`charonctl` without arguments lists the other commands. Only one program can use the serial port at a time.

The Wi-Fi password is stored readable in the badge's flash. Open networks and WPA2 with a password work, enterprise logins do not.

## Smartcard

1. Settings → Security → PIN: choose 6 to 8 digits.
2. Create a login key there. It comes with a self-signed certificate.
3. Restart the badge. The card reader appears on USB only when there is a PIN.

`libccid` knows readers by their USB ID, so add `0x303A`, `0x4001` and a name to the three lists in its `Info.plist`. Then OpenSC finds the card:

```sh
ssh-keygen -D /path/to/opensc-pkcs11.so       # prints the public key
ssh -I /path/to/opensc-pkcs11.so host
```

| Key | PIV slot | Asks |
| --- | --- | --- |
| Login | 9A | PIN once per connection |
| Signing | 9C | PIN and a key press for each signature |
| Mail | 9D | PIN once per connection |

What protects the keys, and what does not:

- Keys lie in flash, encrypted under a secret that takes both the PIN and TROPIC01. After 8 wrong PINs the secret is gone, even if someone restores an old copy of the flash. Only erasing helps then.
- They are not in the ECC slots of TROPIC01. Badges accept the pairing key that Tropic Square publishes, so those slots would sign for anyone who flashes other firmware.
- A key is decrypted in the ESP32-S3 while it signs. Firmware that someone else has changed can read the PIN and the keys, and secure boot is off.

Nobody has audited this. Use it for keys that you can replace.

## Layout

| Path | Contents |
| --- | --- |
| `firmware/` | Everything that runs only on the badge. A workspace of its own |
| `crates/core` | Schedule, alarms, settings, time zones |
| `crates/proto`, `crates/ble` | The badge transfer protocol, and Bluetooth around it |
| `crates/net` | HTTPS and NTP |
| `crates/piv` | PIN and smartcard |
| `crates/ui` | Fonts and screens |
| `tools/charonctl` | Sets up the badge over USB |
| `tools/badge-peer` | A laptop that behaves like a badge |
| `tools/simulator`, `tools/fontgen` | Draw the screens as images, convert the fonts |
| `tools/stock-oracle` | Runs the C++ of the stock firmware against `crates/proto` |
| `app/` | The [phone app](app/README.md), which sets up the badge over Bluetooth |

Tests run on the computer:

```sh
nix develop -c cargo test --workspace
UPDATE_SNAPSHOTS=1 nix develop -c cargo test -p badge-ui     # after changing a screen
```

## Releases

[GitHub Actions](.github/workflows/release.yml) checks pull requests. On `main` it also publishes `v0.1.<run number>`, which is the version of the app and the firmware. The run number is the app's version code, so keep that counter when you change the workflow.

The `release` environment is limited to `main`. It holds the secrets `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and `ANDROID_KEY_PASSWORD`, and the variable `ANDROID_SIGNING_CERT_SHA256`. Back up the key: Android accepts updates only from the same one.

## Origin and licence

Charon began as a fork of [rugart](https://gitlab.com/roosemberth/rugart) by Roosembert Palacios, written at 39C3. The transfer protocol and parts of the schedule come from [cdc-badge-os](https://github.com/krim404/cdc-badge-os) and its [congress plugin](https://github.com/krim404/cdc-badge-plugins). The AGPL smartcard code of cdc-badge-os is not used.

GPL-3.0-or-later. Source Sans is under the [SIL Open Font License](crates/ui/assets/OFL.txt). `firmware/vendor/radium` is MIT, with a one-line fix for Xtensa.

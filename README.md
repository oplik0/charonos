# Rugart — PIV / CCID Smartcard backed by TROPIC01

> **Origin story**
> This project was born during **39C3** ([https://app.media.ccc.de/b/congress/2025](https://app.media.ccc.de/b/congress/2025)), at the **CDC**
> ([https://decentral.community/39C3/](https://decentral.community/39C3/)), right on the verge of the **CDC-badge 1.0**
> ([https://github.com/riatlabs/cdc-badge](https://github.com/riatlabs/cdc-badge)) and the **TROPIC01 secure element**.
>
> Development stopped at the end of congress — what you see here is a snapshot of work-in-progress, not a finished product.

## Overview

Rugart explores how to expose the **TROPIC01 secure element** as a
**standards-compliant PIV smartcard** over **USB CCID**, usable with existing
host middleware such as:

* pcsc-lite
* OpenSC
* PKCS#11 tools

The goal is simple (the implementation less so):

> **Plug the device into an arbitrary machine and use TROPIC01 via standard
> smartcard tooling — no custom host drivers.**

The current hardware platform is an **ESP32-S3–based board**, but this is
incidental. The ESP32-S3 is merely a convenient USB-capable MCU acting as
transport glue and policy engine.

> **Ye be warned:**
> You are stepping into a minefield of legacy, convoluted mindsets and their
> ensuing protocols.

This is not dissuasive — it’s explanatory. Smartcards, CCID, ISO 7816, PIV, and
PKCS#11 are old, opinionated, and full of historical quirks. If something feels
awkward, it probably is — and for a reason.

## Hardware

### Core component

* **TROPIC01** [secure element](https://tropicsquare.github.io/libtropic/latest/)
  Intended to perform all private-key operations. Keys never leave the SE.

### Development carrier (current)

* **CDC Badge**
  [https://github.com/riatlabs/cdc-badge](https://github.com/riatlabs/cdc-badge)

Chosen because ~~it provides native USB, existing CDC support, and an easy path to
CCID experimentation~~ it was there. Nothing in the design fundamentally depends
on this board or MCU.

## Architecture (high level)

* USB **composite device**
  * CDC (logging / future REPL)
  * CCID (smartcard interface)
* CCID layer forwards APDUs verbatim
* ISO 7816 APDU parser
* **Smartcard router**
  * Tracks app selection
  * Handles reset semantics
* **PIV application**
  * Implements a `CardApp` trait
  * Receives routed APDUs
* (Planned) crypto backend via **TROPIC01**

Transport, protocol, and crypto are intentionally kept separate.

## Current Status

* USB composite device works
  * CDC logging works
  * CCID enumerates correctly
* CCID behavior
  * Card is always present
  * Card reset follows CCID power reset
  * `XfrBlock` APDUs are forwarded to the smartcard controller
* Smartcard controller
  * Routes ISO 7816 APDUs to either “no app” or the PIV app
* PIV application
  * Implements SELECT handling and routing
  * **Not yet detected by OpenSC’s `card-piv` driver**
  * Debugging was ongoing when development stopped

## Notes on compatibility (a.k.a. reality)

* **CCID is not purely descriptor-based**
  pcsc-lite / OpenSC maintain whitelists of known CCID readers. A “generic”
  CCID device may be ignored.
  → A known reader had to be spoofed to proceed.

* **PIV is also behavior-matched**
  OpenSC probes for known PIV app behaviors, not just the AID.
  → The PIV app attempts to resemble a known implementation.

* **Controlled hacks only**
  To limit the blast radius:

  * A minimal, local TLV implementation is used
  * Only the subset required for PIV is supported
  * Quirks are explicit and contained

This is a pragmatic compromise to interoperate with existing middleware without
patching hosts.

## Development setup (illustrative)

The following reflects one working setup and is **not normative**.

### Toolchain

* ESP Rust toolchain installed via `espup`
  [https://github.com/esp-rs/espup](https://github.com/esp-rs/espup)
* Installed inside an Ubuntu OCI container

Example container invocation:

```bash
podman run --rm -p 2222:22 -it \
  -v "$(pwd):/ws" \
  -w /ws \
  esp32-dev
```

(`esp32-dev` is a locally built image with the toolchain and an SSH server for
remote development.)

### Build

```bash
cargo build --release
```

### Flashing (ESP32-S3 specifics)

Manual **download mode** is required:

1. Assert GPIO0 to GND
2. Reset the board
3. Release GPIO0

Automatic RTS/CTS flashing is not implemented. A manual reset is also required
after flashing to start the application.

Practical workaround used during development:

```bash
espflash flash \
  --chip esp32s3 \
  target/xtensa-esp32s3-none-elf/*/rugart \
  --monitor ; tio /dev/ttyACM0
```

## Host-side debugging (examples)

```bash
pcsc_scan -t 1
sudo pcscd -f -a -d
```

OpenSC probing:

```bash
OPENSC_DEBUG=9 \
pkcs11-tool \
  --module "$(nix eval p#opensc --raw)/lib/opensc-pkcs11.so" \
  --list-mechanisms
```

## Closing note

This repository captures a moment: a working CCID/PIV skeleton, sane internal
architecture, and a clear path toward real crypto — paused at the end of congress.

If you pick it up: good luck, have fun, and may your status words always be correct.

# License

This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version.

This program is distributed in the hope that it will be useful, but WITHOUT ANY
WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A
PARTICULAR PURPOSE. See the GNU General Public License for more details.

You should have received a copy of the GNU General Public License along with
this program. If not, see <https://www.gnu.org/licenses/>.

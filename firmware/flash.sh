#!/bin/sh
# Flashes the badge on USB. `cargo run` calls this with the built firmware.
set -eu
cd "$(dirname "$0")"

port() {
    for path in /dev/serial/by-id/usb-*"$1"*; do
        [ -e "$path" ] && echo "$path" && return
    done
    return 1
}

if running=$(port CDC_Badge_Charon); then
    stty -F "$running" raw -echo
    printf 'BOOTLOADER\r\n' >"$running"
    sleep 1
fi
tries=0
until rom=$(port Espressif); do
    tries=$((tries + 1))
    if [ "$tries" -gt 20 ]; then
        echo "No badge found. Connect GPIO0 to ground while you plug it in." >&2
        exit 1
    fi
    sleep 0.5
done

image=$(mktemp)
trap 'rm -f "$image"' EXIT
./image.sh "$1" "$image"
# Only a watchdog reset leaves download mode.
esptool --chip esp32s3 --port "$rom" --after watchdog-reset write-flash 0x0 "$image"

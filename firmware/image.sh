#!/bin/sh
# Turns the built firmware into one image for flash offset 0.
set -eu
exec espflash save-image --chip esp32s3 --flash-size 16mb --partition-table "$(dirname "$0")/partitions.csv" \
    --merge --skip-padding "$1" "$2"

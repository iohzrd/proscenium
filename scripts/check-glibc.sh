#!/usr/bin/env bash
# Exit with status 1 unless a host's glibc is at least the newest glibc symbol version a
# binary references. deploy-server.sh and provision-server.sh run it before uploading
# the server, which is linked against this machine's glibc.
#
#   scripts/check-glibc.sh BINARY HOST_GLIBC
#
# HOST_GLIBC is the host's `getconf GNU_LIBC_VERSION` output ("glibc 2.43") or a version.
set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "usage: $0 BINARY HOST_GLIBC" >&2
    exit 2
fi
binary=$1
host=${2#glibc }
if [[ ! "$host" =~ ^[0-9]+(\.[0-9]+)+$ ]]; then
    echo "not a glibc version: '$2'" >&2
    exit 1
fi
if ! command -v objdump >/dev/null; then
    echo "objdump (binutils) is required to read the glibc versions $binary references" >&2
    exit 1
fi

symbols="$(objdump -T "$binary")"
required="$(grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' <<<"$symbols" | sed 's/^GLIBC_//' |
    sort -uV | tail -n 1 || true)"
if [[ -z "$required" ]]; then
    echo "$binary references no versioned glibc symbols" >&2
    exit 1
fi
if [[ "$(printf '%s\n' "$required" "$host" | sort -V | tail -n 1)" != "$host" ]]; then
    echo "$binary needs glibc $required; the host has glibc $host" >&2
    exit 1
fi
echo "$binary needs glibc $required; the host has glibc $host"

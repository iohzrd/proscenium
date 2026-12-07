#!/usr/bin/env bash
# Print the version the discovery server reports at /api/v1/info: the date (UTC) and short
# hash of the commit HEAD names, for example 2026.12.06+abc1234, followed by ".modified"
# when the files the server is built from (server/, crates/proscenium-types/, and the
# workspace's Cargo.toml and Cargo.lock) differ from that commit. deploy-server.sh and
# provision-server.sh build the server with it in PROSCENIUM_SERVER_VERSION; a build
# without it reports "dev".
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
version="$(TZ=UTC git log -1 --date=format-local:%Y.%m.%d --format=%cd+%h)"
sources=(server crates/proscenium-types Cargo.toml Cargo.lock)
if [[ -n "$(git status --porcelain --untracked-files=no -- "${sources[@]}")" ]]; then
    version="$version.modified"
fi
echo "$version"

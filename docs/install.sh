#!/bin/sh
# Install the GNU/Linux datagen binary from a GitHub Release.
set -eu

die() {
    printf '%s\n' "$*" >&2
    exit 1
}

usage() {
    printf '%s\n' 'Usage: sh install.sh [--version vX.Y.Z] [--bin-dir DIR]' \
        'Installs the latest release to ~/.local/bin by default.'
}

download() {
    curl -q -fsSL --proto '=https' --proto-redir '=https' --retry 2 \
        --connect-timeout 15 --max-time 300 --output "$2" "$1"
}

main() {
    endpoint=latest/download
    bin_dir=
    while [ "$#" -gt 0 ]; do
        case $1 in
            --version)
                [ "$#" -ge 2 ] || die 'Missing release tag after --version'
                case $2 in
                    *[!a-zA-Z0-9.+-]*) die "Invalid release tag: $2" ;;
                    v[0-9]*) endpoint=download/$2 ;;
                    *) die "Expected a v-prefixed release tag, got: $2" ;;
                esac
                shift 2 ;;
            --bin-dir)
                [ "$#" -ge 2 ] && [ -n "$2" ] || die 'Missing directory after --bin-dir'
                case $2 in --*) die 'Missing directory after --bin-dir' ;; esac
                bin_dir=$2
                shift 2 ;;
            -h|--help) usage; return ;;
            *) usage >&2; die "Unknown option: $1" ;;
        esac
    done
    if [ -z "$bin_dir" ]; then
        [ -n "${HOME:-}" ] || die 'Set HOME or supply --bin-dir DIR'
        bin_dir=$HOME/.local/bin
    fi
    case $bin_dir in /*) ;; *) bin_dir=$PWD/$bin_dir ;; esac

    case "$(uname -s) $(uname -m)" in
        'Linux x86_64') target=x86_64-unknown-linux-gnu ;;
        'Linux aarch64'|'Linux arm64') target=aarch64-unknown-linux-gnu ;;
        *) die 'This installer supports GNU/Linux on x86_64 or ARM64.' ;;
    esac
    command -v curl >/dev/null || die 'curl is required'
    command -v sha256sum >/dev/null || die 'sha256sum is required'
    asset=datagen-$target
    url=https://github.com/guangl/dm-database-datagen/releases/$endpoint

    mkdir -p "$bin_dir"
    [ ! -d "$bin_dir/datagen" ] || die "Destination is a directory: $bin_dir/datagen"
    stage=$(mktemp -d "$bin_dir/.datagen-install.XXXXXXXX")
    trap 'rm -rf "$stage"' 0
    trap 'exit 1' HUP INT TERM

    download "$url/SHA256SUMS" "$stage/SHA256SUMS"
    download "$url/$asset" "$stage/$asset"
    awk -v asset="$asset" '$2 == asset || $2 == "*" asset { print; found++ } END { exit found != 1 }' \
        "$stage/SHA256SUMS" > "$stage/expected" || die "Missing or ambiguous checksum for $asset"
    (cd "$stage" && sha256sum -c expected) || die "Checksum verification failed for $asset"
    chmod 755 "$stage/$asset"
    "$stage/$asset" --version || die 'Cannot run this release binary on this host.'
    mv -f "$stage/$asset" "$bin_dir/datagen"
    printf 'Installed %s/datagen\n' "$bin_dir"
}

main "$@"

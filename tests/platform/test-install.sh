#!/bin/sh
# Run from the repository root with the native binary and its Rust target.
set -eu
binary=${1:?Pass the built datagen executable}
asset=datagen-${2:?Pass the release target triple}
stage=$(mktemp -d)
trap 'rm -rf "$stage"' 0
trap 'exit 1' HUP INT TERM

release_files="$stage/release assets"
bin_dir="$stage/installed tools"
mkdir -p "$release_files" "$stage/tools"
cp "$binary" "$release_files/$asset"
(
    cd "$release_files"
    sha256sum "$asset" > SHA256SUMS
    printf '%064d  datagen-aarch64-apple-darwin\n' 0 >> SHA256SUMS
)

# Only the two expected URLs have a local response. All other requests fail.
cat > "$stage/tools/curl" <<'SH'
#!/bin/sh
set -eu
url=
output=
while [ "$#" -gt 0 ]; do
    case $1 in
        --output) output=$2; shift 2 ;;
        https://*) url=$1; shift ;;
        *) shift ;;
    esac
done
case $url in
    "$release_url/$asset"|"$release_url/SHA256SUMS") cp "$release_files/${url##*/}" "$output" ;;
    *) echo "Unexpected download: $url" >&2; exit 1 ;;
esac
SH
chmod +x "$stage/tools/curl"
PATH="$stage/tools:$PATH"
releases=https://github.com/guangl/dm-database-datagen/releases
release_url=$releases/latest/download
export PATH asset release_files release_url

sh docs/install.sh --bin-dir "$bin_dir"
cmp "$binary" "$bin_dir/datagen"
version=$("$binary" --version)
test "$("$bin_dir/datagen" --version)" = "$version"

tag=v${version#datagen }
release_url=$releases/download/$tag
printf '\nmodified download\n' >> "$release_files/$asset"
if sh docs/install.sh --version "$tag" --bin-dir "$bin_dir" > "$stage/log" 2>&1; then
    echo 'Installation accepted a corrupt binary' >&2
    exit 1
fi
grep -Fq 'Checksum verification failed' "$stage/log"
cmp "$binary" "$bin_dir/datagen"
printf 'Verified installation and checksum rejection for %s\n' "$asset"

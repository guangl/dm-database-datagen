#!/bin/sh
# Exercise the public CLI using the same /bin/sh commands as a user.
set -eu

binary=${1:-datagen}
stage=$(mktemp -d)
trap 'rm -rf "$stage"' 0
trap 'exit 1' HUP INT TERM

"$binary" --version | grep '^datagen [0-9]'
"$binary" --help | grep 'completions' > /dev/null
"$binary" --dameng-plugin-info > "$stage/plugin info.toml"
grep 'datagen' "$stage/plugin info.toml" > /dev/null

"$binary" generate --table app.demo --rows 2 | awk '
    /^INSERT INTO "APP"\."DEMO"/ { rows++ }
    END { exit !(rows == 2 && NR == 2) }'
"$binary" from-sql --help | grep -e '--sql-file' > /dev/null
if printf '\377' | "$binary" from-sql --sql-file - > "$stage/stdout" 2> "$stage/stderr"; then
    echo 'Expected invalid UTF-8 on stdin to fail' >&2
    exit 1
fi
test ! -s "$stage/stdout"
grep 'UTF-8' "$stage/stderr" > /dev/null

if "$binary" --invalid-option > "$stage/stdout" 2> "$stage/stderr"; then
    echo 'Invalid option unexpectedly succeeded' >&2
    exit 1
fi
test ! -s "$stage/stdout"
test -s "$stage/stderr"

"$binary" completions bash > "$stage/datagen.bash"
bash -n "$stage/datagen.bash"
bash --noprofile --norc -c '. "$1" && complete -p datagen' sh "$stage/datagen.bash" > /dev/null

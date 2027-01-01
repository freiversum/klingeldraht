#!/bin/sh
# Brings po/*.po up to the source code (needs gettext).
set -e
cd "$(dirname "$0")/.."
template=$(mktemp)
trap 'rm -f "$template"' EXIT
xgettext --language=Rust --from-code=UTF-8 --keyword= -kt -kngettext:1,2 -knt:1,2 --no-wrap --sort-by-file \
  --package-name=klingeldraht -o "$template" crates/app/src/*.rs crates/app/src/*/*.rs
for po in po/*.po; do
  msgmerge --quiet --update --backup=none --no-fuzzy-matching --no-wrap "$po" "$template"
  msgfmt --statistics -o /dev/null "$po"
done

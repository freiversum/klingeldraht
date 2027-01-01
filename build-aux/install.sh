#!/bin/sh
# Installs Klingeldraht for the current user, until there is a package.
# GNOME shows notifications only from apps with an installed desktop file.
set -e
cd "$(dirname "$0")/.."
prefix="${PREFIX:-$HOME/.local}"
cargo build --release -p klingeldraht
install -Dm755 target/release/klingeldraht "$prefix/bin/klingeldraht"
install -Dm644 data/de.linuxundich.Klingeldraht.desktop -t "$prefix/share/applications"
install -Dm644 data/de.linuxundich.Klingeldraht.metainfo.xml -t "$prefix/share/metainfo"
# GNOME looks for these only in the folders of the system.
case "$prefix" in
  /usr*) install -Dm644 data/de.linuxundich.Klingeldraht.search-provider.ini \
    -t "$prefix/share/gnome-shell/search-providers" ;;
esac
# GNOME often does not search ~/.local/bin. It then takes the desktop file for
# invalid and drops all notifications without a word.
sed -i "s|^Exec=klingeldraht|Exec=\"$prefix/bin/klingeldraht\"|" \
  "$prefix/share/applications/de.linuxundich.Klingeldraht.desktop"
for icon in scalable/apps/de.linuxundich.Klingeldraht.svg symbolic/apps/de.linuxundich.Klingeldraht-symbolic.svg; do
  install -Dm644 "data/icons/hicolor/$icon" "$prefix/share/icons/hicolor/$icon"
done
# A cache made before does not know the new icons and hides them.
cache="$prefix/share/icons/hicolor"
if [ -e "$cache/icon-theme.cache" ]; then
  gtk-update-icon-cache -qft "$cache"
fi
# Lets the browser find the app for phone links.
if command -v update-desktop-database >/dev/null; then
  update-desktop-database -q "$prefix/share/applications"
fi
for mo in target/locale/*/LC_MESSAGES/klingeldraht.mo; do
  install -Dm644 "$mo" "$prefix/share/${mo#target/}"
done
echo "Installed in $prefix."

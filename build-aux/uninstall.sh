#!/bin/sh
# Removes what install.sh has installed, before changing to the package.
# Settings, login and the start with the session stay.
set -e
prefix="${PREFIX:-$HOME/.local}"
rm -fv "$prefix/bin/klingeldraht" \
  "$prefix/share/applications/de.linuxundich.Klingeldraht.desktop" \
  "$prefix/share/icons/hicolor/scalable/apps/de.linuxundich.Klingeldraht.svg" \
  "$prefix/share/icons/hicolor/symbolic/apps/de.linuxundich.Klingeldraht-symbolic.svg" \
  "$prefix"/share/locale/*/LC_MESSAGES/klingeldraht.mo
# A cache made before does not know the new icons and hides them.
cache="$prefix/share/icons/hicolor"
if [ -e "$cache/icon-theme.cache" ]; then
  gtk-update-icon-cache -qft "$cache"
fi

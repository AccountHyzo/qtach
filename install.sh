#!/bin/sh
# Installs qtach (CLI) and qtach-tray into ~/.local/bin, running from this checkout,
# and starts the tray at login. Re-run after moving the folder.
#   ./install.sh          Python version (PyQt6 tray)
#   ./install.sh --rust   Rust version (cargo build --release; Slint window + KDE tray)
set -eu
rust=0
[ "${1:-}" = "--rust" ] && rust=1
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
autostart="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
mkdir -p "$bin" "$apps" "$autostart"

if [ $rust = 1 ]; then
    (cd "$here" && cargo build --release -p qtach-cli -p qtach-tray)
    pkill -f 'python3 -m qtach[.]tray' 2>/dev/null || true   # stop the Python tray
    pkill -x qtach-tray 2>/dev/null || true
    install -m 755 "$here/target/release/qtach" "$here/target/release/qtach-tray" "$bin/"
else
    for pair in qtach:cli qtach-tray:tray; do
        name=${pair%%:*}; module=${pair#*:}
        cat > "$bin/$name" <<WRAP
#!/bin/sh
PYTHONPATH="$here/src\${PYTHONPATH:+:\$PYTHONPATH}" exec python3 -m qtach.$module "\$@"
WRAP
        chmod +x "$bin/$name"
    done
fi

icons="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
mkdir -p "$icons"
cp "$here/packaging/qtach.svg" "$icons/qtach.svg"
gtk-update-icon-cache -q -t "${icons%/scalable/apps}" 2>/dev/null || true

sed "s|^Exec=.*|Exec=$bin/qtach-tray|" "$here/packaging/qtach-tray.desktop" > "$apps/qtach-tray.desktop"
cp "$apps/qtach-tray.desktop" "$autostart/qtach-tray.desktop"

wp="${XDG_CONFIG_HOME:-$HOME/.config}/wireplumber/wireplumber.conf.d"
mkdir -p "$wp"
if ! cmp -s "$here/packaging/51-jbl-quantum.conf" "$wp/51-jbl-quantum.conf"; then
    cp "$here/packaging/51-jbl-quantum.conf" "$wp/"
    systemctl --user restart wireplumber 2>/dev/null || true  # picks up the Game/Chat/Mic names
fi

rule=/etc/udev/rules.d/70-jbl-quantum.rules
if ! cmp -s "$here/packaging/70-jbl-quantum.rules" "$rule"; then
    echo "Installing udev rule (needs sudo)..."
    sudo install -m 644 "$here/packaging/70-jbl-quantum.rules" "$rule"
    sudo udevadm control --reload && sudo udevadm trigger
fi

hwdb=/etc/udev/hwdb.d/72-jbl-quantum.hwdb
if ! cmp -s "$here/packaging/72-jbl-quantum.hwdb" "$hwdb"; then
    echo "Installing hwdb entry that turns off the headset's mic-mute key (needs sudo)..."
    sudo install -D -m 644 "$here/packaging/72-jbl-quantum.hwdb" "$hwdb"
    sudo systemd-hwdb update && sudo udevadm trigger --subsystem-match=input --action=change
fi

[ $rust = 1 ] || python3 -c 'import PyQt6' 2>/dev/null || echo "Note: the tray needs PyQt6: sudo pacman -S python-pyqt6"
echo "Installed. Run 'qtach-tray &' to start it now; it will start at login from now on."

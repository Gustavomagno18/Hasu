#!/bin/sh
# Instala Hasu para tu usuario (sin root): ~/.local/bin + icono + menú de apps.
# Compila con cargo (requiere Rust, GTK4 y libadwaita con sus archivos de desarrollo).
set -e
cd "$(dirname "$0")"
prefix="${PREFIX:-$HOME/.local}"

if ! command -v cargo >/dev/null 2>&1; then
    echo "Necesitas Rust (cargo) para compilar Hasu. Arch: sudo pacman -S rust" >&2
    exit 1
fi

cargo build --release --locked

# hasu-dmenu debe quedar en el mismo directorio que hasu
install -Dm755 target/release/hasu -t "$prefix/bin"
install -Dm755 target/release/hasu-dmenu -t "$prefix/bin"
install -Dm644 data/io.github.Gustavomagno18.Hasu.desktop -t "$prefix/share/applications"
install -Dm644 data/io.github.Gustavomagno18.Hasu.svg -t "$prefix/share/icons/hicolor/scalable/apps"
# limpieza de la versión anterior en Python
rm -rf "$prefix/share/hasu"
command -v update-desktop-database >/dev/null && update-desktop-database "$prefix/share/applications" || true
echo "Listo. Ejecuta: hasu   (asegúrate de tener $prefix/bin en tu PATH)"

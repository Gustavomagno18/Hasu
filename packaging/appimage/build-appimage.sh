#!/bin/sh
# Genera un AppImage portátil de Hasu en packaging/appimage/.
# Requisitos: cargo y appimagetool (en PATH).
set -eu

cd "$(dirname "$0")/../.."
root="$PWD"

for tool in cargo appimagetool; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Falta '$tool' en el PATH." >&2
        exit 1
    fi
done

version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n1)"
arch="$(uname -m)"
appdir="$(mktemp -d "${TMPDIR:-/tmp}/hasu-appdir.XXXXXX")"
trap 'rm -rf "$appdir"' EXIT

export APPIMAGE_EXTRACT_AND_RUN=1
export ARCH="$arch"

cargo build --release --locked

id="io.github.Gustavomagno18.Hasu"
mkdir -p "$appdir/usr/bin" "$appdir/usr/lib"

install -Dm755 target/release/hasu "$appdir/usr/bin/hasu"
install -Dm755 target/release/hasu-dmenu "$appdir/usr/bin/hasu-dmenu"

# Incluir ani-cli-mx si está instalado en el sistema para que el AppImage sea autónomo.
if command -v ani-cli-mx >/dev/null 2>&1; then
    install -Dm755 "$(command -v ani-cli-mx)" "$appdir/usr/bin/ani-cli-mx"
    for core in /usr/lib/ani-cli-mx/ani-cli-mx-core /usr/libexec/ani-cli-mx; do
        if [ -x "$core" ]; then
            install -Dm755 "$core" "$appdir/usr/libexec/ani-cli-mx"
            break
        fi
    done
fi

# Copiar bibliotecas compartidas sin usar patchelf viejo (que daña ELFs con .relr.dyn).
# Se excluyen glibc, C++, drivers gráficos (Mesa/Vulkan) y librerías base del sistema.
ldd target/release/hasu target/release/hasu-dmenu \
    | awk '/=> \//{print $3}' \
    | sort -u \
    | while IFS= read -r lib; do
        [ -f "$lib" ] || continue
        base="$(basename "$lib")"
        case "$base" in
            ld-linux*|libc.so*|libm.so*|libdl.so*|libpthread.so*|librt.so*|libresolv.so*|\
            libgcc_s.so*|libstdc++.so*|libGL*|libEGL*|libGLES*|libvulkan.so*|libdrm*|\
            libgbm*|libwayland-*|libX11*|libxcb*|libxshmfence*|libexpat*|libfontconfig*|\
            libfreetype*|libfribidi*|libharfbuzz*|libz.so*|libsystemd*|libudev*)
                continue
                ;;
        esac
        cp -L "$lib" "$appdir/usr/lib/$base"
    done

install -Dm644 "data/$id.desktop" "$appdir/usr/share/applications/$id.desktop"
install -Dm644 "data/$id.metainfo.xml" "$appdir/usr/share/metainfo/$id.metainfo.xml"
install -Dm644 "data/$id.svg" "$appdir/usr/share/icons/hicolor/scalable/apps/$id.svg"

ln -sf "usr/share/applications/$id.desktop" "$appdir/$id.desktop"
ln -sf "usr/share/icons/hicolor/scalable/apps/$id.svg" "$appdir/$id.svg"
ln -sf "$id.svg" "$appdir/.DirIcon"

if [ -f /usr/share/glib-2.0/schemas/gschemas.compiled ]; then
    install -Dm644 /usr/share/glib-2.0/schemas/gschemas.compiled \
        "$appdir/usr/share/glib-2.0/schemas/gschemas.compiled"
fi

cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
APPDIR="${APPDIR:-$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)}"
export PATH="$APPDIR/usr/bin:$PATH"
export LD_LIBRARY_PATH="$APPDIR/usr/lib:${LD_LIBRARY_PATH:-}"
export XDG_DATA_DIRS="$APPDIR/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
if [ -d "$APPDIR/usr/share/glib-2.0/schemas" ]; then
    export GSETTINGS_SCHEMA_DIR="$APPDIR/usr/share/glib-2.0/schemas:${GSETTINGS_SCHEMA_DIR:-}"
fi
exec "$APPDIR/usr/bin/hasu" "$@"
EOF
chmod 755 "$appdir/AppRun"

out="$root/packaging/appimage/Hasu-${version}-${arch}.AppImage"
rm -f "$out"
appimagetool "$appdir" "$out"
chmod +x "$out"

echo "AppImage generado en: $out"

#!/bin/sh
# Regenera data/hasu.gresource (se incrusta en el binario con include_bytes!).
# Solo hace falta si cambias algo dentro de data/icons/. Requiere glib-compile-resources
# (paquete glib2-devel / libglib2.0-dev-bin).
set -e
cd "$(dirname "$0")"
glib-compile-resources --sourcedir=. --target=hasu.gresource hasu.gresource.xml
echo "Listo: data/hasu.gresource"

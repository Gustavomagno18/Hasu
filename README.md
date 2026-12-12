# Hasu

Interfaz gráfica ligera (GTK4 + libadwaita) para [ani-cli-mx](https://github.com/Gildedboy/ani-cli-mx), reescrita en Rust.
Busca anime, películas, series y doramas, elige episodio y lo reproduce con mpv. Es mejor que usar un navegador web.
No solo por su bajo consumo de recursos (es un binario nativo, sin intérprete de Python), sino
también la comodidad que ofrece para seguir viendo rápidamente tu contenido favorito sin abrir un navegador pesado.

<p align="center">
  <img src="Preview-menu.png" alt="Menú principal" width="45%" />
  <img src="Preview-video.png" alt="Vista de Anime" width="45%" />
</p>

## Novedades

- **Animes populares** en el menú principal, con portada. Un toque busca ese anime. La lista (AniList) se
  guarda en `~/.cache/hasu/covers/popular.json` y se refresca como mucho cada 3 días; con la caché vigente
  no hay ninguna petición de red al abrir la app, y si no hay red la sección simplemente no aparece.
  Para ordenar por «lo más visto ahora» en vez de «los más populares», cambia `SORT` en `src/popular.rs`
  a `TRENDING_DESC`.
- **Quitar animes de «Continuar viendo»** con el botón de papelera de cada fila (con «Deshacer»).
  Edita directamente el historial de ani-cli-mx (`~/.local/state/ani-cli-mx/ani-hsts`).

- **Barra superior con tres iconos:** consola (registro de ani-cli-mx), GitHub (página del proyecto) e
  información (diálogo «Acerca de» con novedades, créditos y una pestaña de diagnóstico con versiones,
  rutas y herramientas detectadas, lista para copiar al reportar un problema).
- **Portadas más grandes** en resultados y en «Continuar viendo», y los populares en dos filas con scroll lateral.
- El icono de GitHub va embebido en el binario (`data/hasu.gresource`). Si cambias algo en `data/icons/`,
  regénéralo con `data/build-resources.sh` (requiere `glib-compile-resources`).

## Cómo funciona

No reescribe ningún scraper. Ejecuta `ani-cli-mx --dmenu` y pone delante en el `PATH` un `dmenu`
falso (`hasu-dmenu`, un binario aparte que no carga GTK y arranca en ~1 ms). Cada menú que el script mostraría (resultados, episodios, fuente,
controles de reproducción…) llega a Hasu por un socket Unix; tu elección vuelve al script como si
fuera dmenu. Así las fuentes nuevas o arregladas en ani-cli-mx funcionan en Hasu sin tocar nada.

## Requisitos e Instalación Flatpak

Necesitarás instalar estos runtimes de Gnome:

    flatpak install --user flathub org.gnome.Sdk//51 org.gnome.Platform//51

Luego ve a releases, descarga el archivo io.github.Gustavomagno18.Hasu.flatpak, ejecutalo con tu tienda favorita (Bazaar, Gnome software, etcétera)
o instalalo desde la terminal en la carpeta donde lo descargaste con:

    flatpak install io.github.Gustavomagno18.Hasu.flatpak
    
Finalmente la abres y a disfrutar de tus animes favoritos.

## Requisitos (Arch)

    sudo pacman -S gtk4 libadwaita rust
    yay -S ani-cli-mx        # usa paru si no usas yay, trae mpv, curl, fzf, yt-dlp…

`rust` solo hace falta para compilar. En otras distribuciones necesitas Rust y los paquetes de
desarrollo de GTK 4 y libadwaita ≥ 1.5 (por ejemplo `libgtk-4-dev libadwaita-1-dev` en Debian/Ubuntu).
    
## 📥 Pasos para la instalación en tu terminal

    git clone https://github.com/Gustavomagno18/Hasu.git

## Probar sin instalar

    cd Hasu
    cargo run --release

## Instalar para tu usuario

    cd Hasu
    ./install-local.sh

## Instalar en el sistema (solo arch y derivados)

    cd Hasu/packaging/arch
    makepkg -si

## Apoyo

Si te gusta Hasu, considera darle a este repositorio una ⭐ en GitHub.
También puedes seguir mi perfil para más software libre para Linux:  
[GitHub Profile](https://github.com/Gustavomagno18)
    
## Pruebas

`tests/mock-ani-cli-mx` imita los menús del script real. `tests/session.rs` recorre una sesión completa
contra él (búsqueda → episodios → reproductor → atrás → salir) usando el socket y el `hasu-dmenu` reales,
sin necesitar entorno gráfico:

    cargo test

Para probar la interfaz a mano sin red:

    HASU_CLI=$PWD/tests/mock-ani-cli-mx cargo run --release

## Aviso

Hasu no aloja ni distribuye contenido. Respeta las leyes de derechos de autor de tu país.
Licencia: GPL-3.0-or-later (como ani-cli-mx).

## Carátulas

En los menús de **Resultados** y **Continuar viendo**, Hasu muestra carátulas
para anime de forma asíncrona. Usa AniList como catálogo visual común
para las entradas de AnimeAV1, JKAnime, AniDB y AnimeX; ani-cli-mx no entrega
URLs de imágenes en su protocolo de menús, por lo que no hace falta modificar
sus scrapers ni el flujo de reproducción.

Las portadas se consultan mediante una petición GraphQL por menú (hasta 30
entradas de anime), con consultas Jikan adicionales solo para títulos sin resultado. La comparación usa títulos romanizados, ingleses, japoneses
y sinónimos, con normalización de puntuación, acentos y similitud por palabras.
Si AniList no encuentra una coincidencia fiable, Hasu prueba Jikan/MyAnimeList
para un máximo de seis títulos faltantes por menú, respetando una pausa entre
consultas y un máximo de seis intentos de respaldo por menú. Las imágenes se descargan con un máximo de tres transferencias
simultáneas y la caché se recorta a un máximo de 128 MiB al terminar las descargas. Se guardan en
`$XDG_CACHE_HOME/hasu/covers` (o `~/.cache/hasu/covers`). La caché evita repetir
consultas y permite mostrar carátulas sin conexión. La búsqueda de imágenes no
bloquea la interfaz y no añade dependencias Rust: reutiliza `curl`, que ya es
requisito de ani-cli-mx. Se aceptan imágenes únicamente desde los CDN de AniList
y MyAnimeList. Si no hay coincidencia fiable o no hay conexión, la fila se muestra
normalmente con un icono de reemplazo. Para encontrar la imagen,
Hasu envía a AniList únicamente los títulos de hasta 30 entradas de anime por
menú; en un historial mixto ignora películas y doramas. No envía datos de la
cuenta ni el registro de reproducción.

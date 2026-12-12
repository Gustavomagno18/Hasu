//! Acceso directo al historial de «Continuar viendo» de ani-cli-mx.
//!
//! ani-cli-mx guarda el historial en `$ANI_CLI_HIST_DIR/ani-hsts` (por defecto
//! `$XDG_STATE_HOME/ani-cli-mx/ani-hsts`), una línea por entrada con tres
//! columnas separadas por tabulador: `episodio⇥id⇥título`. Borrar una entrada
//! es quitar sus líneas del archivo; no hace falta pasar por el script.
//!
//! Para que el número de fila que muestra el menú coincida con la entrada del
//! archivo se replica exactamente lo que hace `history_entries` del script:
//! una entrada por `id`, en orden de aparición. Además se comprueba la
//! etiqueta antes de borrar, así nunca se quita otra cosa por error.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Una entrada del historial (ya sin duplicados por `id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub episode: String,
    pub id: String,
    pub title: String,
}

impl Entry {
    /// Etiqueta idéntica a la que ani-cli-mx muestra en el menú.
    pub fn label(&self) -> String {
        format!("{} [{}]", clean_title(&self.title), provider_label(&self.id))
    }
}

/// Lo que se quitó, con su posición original, para poder deshacerlo.
#[derive(Debug, Clone)]
pub struct Removed {
    pub title: String,
    lines: Vec<(usize, String)>,
}

/// Ruta del archivo de historial (misma lógica que `default_hist_dir`).
pub fn history_path() -> PathBuf {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    history_path_from(
        var("ANI_CLI_HIST_DIR"),
        var("ANI_CLI_STATE_NAME"),
        var("XDG_STATE_HOME"),
        var("HOME"),
    )
}

/// Parte pura de [`history_path`], para poder probarla sin tocar el entorno.
fn history_path_from(
    hist_dir: Option<std::ffi::OsString>,
    state_name: Option<std::ffi::OsString>,
    xdg_state: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> PathBuf {
    let dir = hist_dir.map(PathBuf::from).unwrap_or_else(|| {
        let state = xdg_state
            .map(PathBuf::from)
            .or_else(|| home.map(|h| PathBuf::from(h).join(".local").join("state")))
            .unwrap_or_else(|| PathBuf::from(".local/state"));
        // El lanzador `ani-cli-mx` fija ANI_CLI_STATE_NAME=ani-cli-mx.
        state.join(state_name.unwrap_or_else(|| "ani-cli-mx".into()))
    });
    dir.join("ani-hsts")
}

fn parse_line(line: &str) -> Option<Entry> {
    let mut parts = line.splitn(3, '\t');
    let episode = parts.next()?.trim();
    let id = parts.next()?.trim();
    let title = parts.next().unwrap_or("").trim();
    if id.is_empty() {
        return None;
    }
    Some(Entry {
        episode: episode.to_string(),
        id: id.to_string(),
        title: title.to_string(),
    })
}

/// Entradas únicas por `id`, en el orden en que las lista el menú.
pub fn entries(path: &Path) -> Vec<Entry> {
    let Ok(text) = fs::read_to_string(path) else { return Vec::new() };
    unique_entries(&text)
}

fn unique_entries(text: &str) -> Vec<Entry> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .filter_map(parse_line)
        .filter(|e| seen.insert(e.id.clone()))
        .collect()
}

/// Quita del archivo la entrada que el menú muestra como fila `row_index`
/// (empezando en 1) con la etiqueta `row_label`. Devuelve `Ok(None)` si no se
/// encuentra una entrada que coincida.
pub fn remove(path: &Path, row_index: &str, row_label: &str) -> io::Result<Option<Removed>> {
    let text = fs::read_to_string(path)?;
    let unique = unique_entries(&text);

    let by_index = row_index
        .trim()
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|i| unique.get(i))
        .filter(|e| e.label() == row_label.trim());
    let target = match by_index {
        Some(e) => e,
        // Respaldo: el archivo cambió desde que se abrió el menú.
        None => match unique.iter().find(|e| e.label() == row_label.trim()) {
            Some(e) => e,
            None => return Ok(None),
        },
    };

    let mut kept = String::with_capacity(text.len());
    let mut removed = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if parse_line(line).is_some_and(|e| e.id == target.id) {
            removed.push((n, line.to_string()));
        } else {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    if removed.is_empty() {
        return Ok(None);
    }
    write_atomic(path, &kept)?;
    Ok(Some(Removed {
        title: clean_title(&target.title),
        lines: removed,
    }))
}

/// Deshace un [`remove`]: vuelve a poner las líneas en su sitio original.
pub fn restore(path: &Path, removed: &Removed) -> io::Result<()> {
    let text = fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    for (pos, line) in &removed.lines {
        lines.insert((*pos).min(lines.len()), line.clone());
    }
    let mut out = lines.join("\n");
    out.push('\n');
    write_atomic(path, &out)
}

/// Escribe en un archivo vecino y lo renombra: el historial nunca queda a medias.
fn write_atomic(path: &Path, contents: &str) -> io::Result<()> {
    let tmp = path.with_extension(format!("hasu-{}.tmp", std::process::id()));
    fs::write(&tmp, contents)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// `clean_history_title` del script: quita « (N episodios)» al final.
fn clean_title(title: &str) -> String {
    let t = title.trim_end();
    if let Some(stripped) = t.strip_suffix(')') {
        if let Some(open) = stripped.rfind('(') {
            let inner = &stripped[open + 1..];
            let is_count = inner
                .strip_suffix(" episodios")
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit() || c == '.'));
            if is_count {
                return t[..open].trim_end().to_string();
            }
        }
    }
    title.to_string()
}

/// `history_provider_label` del script.
fn provider_label(id: &str) -> &'static str {
    if id.starts_with("pelisplus:movie:") {
        "PelisPlusHD · Película"
    } else if id.starts_with("pelisplus:series:") {
        "PelisPlusHD · Serie"
    } else if id.starts_with("pelisplus:dorama:") {
        "PelisPlusHD · Dorama"
    } else if id.starts_with("animeflv:") {
        "AnimeFLV"
    } else if id.starts_with("jkanime:") {
        "JKAnime"
    } else if id.starts_with("animeav1:") {
        "AnimeAV1"
    } else if id.starts_with("anidb:") {
        "AniDB"
    } else if id.starts_with("animex:") {
        "AnimeX"
    } else {
        "Fuente desconocida"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "12\tjkanime:naruto\tNaruto (220 episodios)\n\
                          3\tanimeav1:bleach\tBleach\n\
                          5\tjkanime:naruto\tNaruto (220 episodios)\n\
                          1\tpelisplus:movie:77\tKimi no Na wa\n";

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hasu-hist-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ani-hsts");
        fs::write(&file, SAMPLE).unwrap();
        file
    }

    #[test]
    fn etiquetas_como_el_script() {
        let e = unique_entries(SAMPLE);
        assert_eq!(e.len(), 3, "se deduplica por id");
        assert_eq!(e[0].label(), "Naruto [JKAnime]");
        assert_eq!(e[1].label(), "Bleach [AnimeAV1]");
        assert_eq!(e[2].label(), "Kimi no Na wa [PelisPlusHD · Película]");
        assert_eq!(clean_title("One Piece (1100.5 episodios)"), "One Piece");
        assert_eq!(clean_title("Raro (varios)"), "Raro (varios)");
    }

    #[test]
    fn borra_todas_las_lineas_del_id_y_deshace() {
        let file = temp_file("borrar");
        let removed = remove(&file, "1", "Naruto [JKAnime]").unwrap().expect("coincide");
        assert_eq!(removed.title, "Naruto");
        let left = fs::read_to_string(&file).unwrap();
        assert!(!left.contains("naruto"));
        assert_eq!(entries(&file).len(), 2);

        restore(&file, &removed).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), SAMPLE);
        let _ = fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn no_borra_si_la_etiqueta_no_coincide() {
        let file = temp_file("etiqueta");
        // índice 2 es Bleach, pero se pide otra etiqueta que no existe
        assert!(remove(&file, "2", "Otro [JKAnime]").unwrap().is_none());
        assert_eq!(fs::read_to_string(&file).unwrap(), SAMPLE);
        // índice desfasado pero etiqueta válida: se encuentra por etiqueta
        let r = remove(&file, "9", "Bleach [AnimeAV1]").unwrap().expect("por etiqueta");
        assert_eq!(r.title, "Bleach");
        let _ = fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn ruta_del_historial_como_el_script() {
        let os = |s: &str| Some(std::ffi::OsString::from(s));
        let p = history_path_from;
        assert_eq!(p(os("/h"), None, os("/s"), os("/home/u")), PathBuf::from("/h/ani-hsts"));
        assert_eq!(p(None, None, os("/s"), os("/home/u")), PathBuf::from("/s/ani-cli-mx/ani-hsts"));
        assert_eq!(p(None, None, None, os("/home/u")), PathBuf::from("/home/u/.local/state/ani-cli-mx/ani-hsts"));
        assert_eq!(p(None, os("otro"), os("/s"), None), PathBuf::from("/s/otro/ani-hsts"));
    }

    #[test]
    fn archivo_inexistente_es_error() {
        assert!(remove(Path::new("/nonexistent/ani-hsts"), "1", "x").is_err());
    }
}

//! Lista de animes populares para la pantalla de inicio.
//!
//! Pensado para costar casi nada:
//! * una sola petición GraphQL a AniList, que se guarda en
//!   `~/.cache/hasu/covers/popular.json` y se reutiliza durante [`TTL`]
//!   (con la caché vigente la aplicación no toca la red al arrancar);
//! * si la red falla se usa la caché vieja, y si no hay ninguna la sección
//!   simplemente no aparece;
//! * las portadas comparten la caché de `covers` (mismo límite de disco) y se
//!   descargan con `curl` en un máximo de tres hilos;
//! * todo ocurre en hilos de fondo: la interfaz solo recibe [`Event`]s.
//!
//! Para cambiar el criterio basta con editar [`SORT`]: `POPULARITY_DESC`
//! (los más populares de siempre) o `TRENDING_DESC` (lo que más se ve ahora).

use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::covers::{allowed_image_url, cache_dir, download_image, trim_cache, valid_image};

const API_URL: &str = "https://graphql.anilist.co";
/// Criterio de AniList para ordenar la lista.
const SORT: &str = "POPULARITY_DESC";
/// Cuántos animes se muestran.
pub const LIMIT: usize = 22;
/// La lista cambia despacio: se refresca como mucho cada tres días.
const TTL: Duration = Duration::from_secs(3 * 24 * 60 * 60);
const MAX_PARALLEL_DOWNLOADS: usize = 3;

/// Correcciones a mano del texto de búsqueda: (título mostrado, búsqueda).
/// El romaji de AniList a veces no se parece nada al nombre con que las fuentes
/// listan el anime (p. ej. «Hagane no Renkinjutsushi: Fullmetal Alchemist»).
/// Si otro anime popular te busca algo que no es, agrégalo aquí.
const QUERY_OVERRIDES: [(&str, &str); 2] = [
    ("Fullmetal Alchemist: Brotherhood", "Fullmetal Alchemist Brotherhood"),
    ("Hunter x Hunter (2011)", "Hunter x Hunter"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: u64,
    /// Título para mostrar (inglés si existe, si no romaji).
    pub title: String,
    /// Texto con el que se busca en ani-cli-mx (romaji, el más común en las fuentes).
    pub query: String,
    pub cover_url: String,
}

/// Lo que el hilo de fondo comunica a la interfaz.
pub enum Event {
    /// La lista está lista; las tarjetas pueden crearse (sin portada todavía).
    List(Vec<Item>),
    /// La portada del elemento `index` ya está en disco.
    Cover(usize, PathBuf),
}

/// Carga la lista (caché o red) y sus portadas, avisando por `on_event`.
/// Bloquea: llamar desde un hilo de trabajo, nunca desde el de la interfaz.
pub fn load<F: FnMut(Event)>(mut on_event: F) {
    let cache = cache_dir();
    if fs::create_dir_all(&cache).is_err() {
        return;
    }
    let file = cache.join("popular.json");

    let cached = read_cache(&file);
    let items = match cached {
        Some((age, items)) if age < TTL => items,
        stale => match fetch() {
            Some(items) => {
                write_cache(&file, &items);
                items
            }
            None => match stale {
                Some((_, items)) => items,
                None => return,
            },
        },
    };
    if items.is_empty() {
        return;
    }
    // Se aplica aquí (y no al guardar) para que también valga con la caché ya escrita.
    let items: Vec<Item> = items.into_iter().map(apply_overrides).collect();
    on_event(Event::List(items.clone()));

    let mut jobs = VecDeque::new();
    for (index, item) in items.iter().enumerate() {
        let path = cache.join(format!("p{}.img", item.id));
        if valid_image(&path) {
            on_event(Event::Cover(index, path));
        } else if allowed_image_url(&item.cover_url) {
            jobs.push_back((index, item.cover_url.clone(), path));
        }
    }
    if jobs.is_empty() {
        return;
    }

    let workers = MAX_PARALLEL_DOWNLOADS.min(jobs.len());
    let jobs = Arc::new(Mutex::new(jobs));
    let (tx, rx) = mpsc::channel::<(usize, PathBuf)>();
    for _ in 0..workers {
        let jobs = Arc::clone(&jobs);
        let tx = tx.clone();
        thread::spawn(move || loop {
            let job = jobs.lock().ok().and_then(|mut queue| queue.pop_front());
            let Some((index, url, path)) = job else { break };
            if download_image(&url, &path) {
                let _ = tx.send((index, path));
            }
        });
    }
    drop(tx);
    for (index, path) in rx {
        on_event(Event::Cover(index, path));
    }
    trim_cache(&cache);
}

fn apply_overrides(mut item: Item) -> Item {
    if let Some((_, query)) = QUERY_OVERRIDES
        .iter()
        .find(|(title, _)| title.eq_ignore_ascii_case(&item.title))
    {
        item.query = (*query).to_string();
    }
    item
}

// ---------------------------------------------------------------------------
// Caché de la lista
// ---------------------------------------------------------------------------

fn read_cache(file: &std::path::Path) -> Option<(Duration, Vec<Item>)> {
    let value: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    if value.get("sort")?.as_str()? != SORT {
        return None;
    }
    let fetched = value.get("fetched")?.as_u64()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let mut age = Duration::from_secs(now.saturating_sub(fetched));
    // Una caché hecha con otro `LIMIT` se considera vencida: se vuelve a pedir
    // la lista, pero sigue sirviendo de respaldo si no hay red.
    if value.get("limit").and_then(Value::as_u64) != Some(LIMIT as u64) {
        age = Duration::MAX;
    }
    let items = value
        .get("items")?
        .as_array()?
        .iter()
        .filter_map(|v| {
            Some(Item {
                id: v.get("id")?.as_u64()?,
                title: v.get("title")?.as_str()?.to_string(),
                query: v.get("query")?.as_str()?.to_string(),
                cover_url: v.get("cover")?.as_str()?.to_string(),
            })
        })
        .collect();
    Some((age, items))
}

fn write_cache(file: &std::path::Path, items: &[Item]) {
    let fetched = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let value = json!({
        "sort": SORT,
        "limit": LIMIT,
        "fetched": fetched,
        "items": items.iter().map(|i| json!({
            "id": i.id, "title": i.title, "query": i.query, "cover": i.cover_url,
        })).collect::<Vec<_>>(),
    });
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    if fs::write(&tmp, value.to_string()).is_ok() && fs::rename(&tmp, file).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

// ---------------------------------------------------------------------------
// AniList
// ---------------------------------------------------------------------------

fn fetch() -> Option<Vec<Item>> {
    let query = format!(
        "query {{ Page(perPage: {LIMIT}) {{ media(type: ANIME, sort: {SORT}, isAdult: false, format_in: [TV, MOVIE]) \
         {{ id title {{ romaji english }} coverImage {{ large medium }} }} }} }}"
    );
    let payload = json!({ "query": query }).to_string();

    let mut child = Command::new("curl")
        .args([
            "--fail", "--location", "--proto", "=https", "--proto-redir", "=https",
            "--silent", "--show-error", "--compressed",
            "--connect-timeout", "4", "--max-time", "12",
            "--user-agent", concat!("Hasu/", env!("CARGO_PKG_VERSION"), " (GTK desktop client)"),
            "--header", "Content-Type: application/json",
            "--data-binary", "@-",
            API_URL,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(payload.as_bytes()).ok()?;
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let response: Value = serde_json::from_slice(&output.stdout).ok()?;
    let items = parse_response(&response);
    (!items.is_empty()).then_some(items)
}

fn parse_response(response: &Value) -> Vec<Item> {
    let Some(media) = response
        .pointer("/data/Page/media")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    media
        .iter()
        .filter_map(|m| {
            let id = m.get("id")?.as_u64()?;
            let romaji = m.pointer("/title/romaji").and_then(Value::as_str).filter(|s| !s.is_empty());
            let english = m.pointer("/title/english").and_then(Value::as_str).filter(|s| !s.is_empty());
            let query = romaji.or(english)?.to_string();
            let title = english.or(romaji)?.to_string();
            let cover_url = m
                .pointer("/coverImage/large")
                .or_else(|| m.pointer("/coverImage/medium"))
                .and_then(Value::as_str)?
                .to_string();
            allowed_image_url(&cover_url).then_some(Item { id, title, query, cover_url })
        })
        .take(LIMIT)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpreta_la_respuesta_de_anilist() {
        let response = json!({ "data": { "Page": { "media": [
            { "id": 16498, "title": { "romaji": "Shingeki no Kyojin", "english": "Attack on Titan" },
              "coverImage": { "large": "https://s4.anilist.co/file/anilistcdn/media/anime/cover/large/bx16498.jpg" } },
            { "id": 1, "title": { "romaji": "Solo Romaji", "english": null },
              "coverImage": { "medium": "https://s4.anilist.co/file/anilistcdn/media/anime/cover/medium/b1.jpg" } },
            { "id": 2, "title": { "romaji": "Dominio ajeno", "english": null },
              "coverImage": { "large": "https://example.com/x.jpg" } },
            { "id": 3, "title": { "romaji": "Sin portada", "english": null }, "coverImage": {} }
        ] } } });
        let items = parse_response(&response);
        assert_eq!(items.len(), 2, "se descartan dominios no permitidos y sin portada");
        assert_eq!(items[0].title, "Attack on Titan");
        assert_eq!(items[0].query, "Shingeki no Kyojin");
        assert_eq!(items[1].title, "Solo Romaji");
        assert_eq!(items[1].query, "Solo Romaji");
        assert!(parse_response(&json!({ "errors": [] })).is_empty());
    }

    #[test]
    fn corrige_la_busqueda_de_fullmetal() {
        let item = Item {
            id: 5114,
            title: "Fullmetal Alchemist: Brotherhood".into(),
            query: "Hagane no Renkinjutsushi: Fullmetal Alchemist".into(),
            cover_url: String::new(),
        };
        assert_eq!(apply_overrides(item).query, "Fullmetal Alchemist Brotherhood");
        let hxh = Item {
            id: 11061,
            title: "Hunter x Hunter (2011)".into(),
            query: "Hunter x Hunter (2011)".into(),
            cover_url: String::new(),
        };
        assert_eq!(apply_overrides(hxh).query, "Hunter x Hunter");
        let other = Item { id: 1, title: "Naruto".into(), query: "Naruto".into(), cover_url: String::new() };
        assert_eq!(apply_overrides(other).query, "Naruto");
    }

    #[test]
    fn la_cache_va_y_vuelve() {
        let dir = std::env::temp_dir().join(format!("hasu-pop-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("popular.json");
        let items = vec![Item {
            id: 7,
            title: "T".into(),
            query: "Q".into(),
            cover_url: "https://s4.anilist.co/file/anilistcdn/media/anime/cover/large/b7.jpg".into(),
        }];
        write_cache(&file, &items);
        let (age, read) = read_cache(&file).expect("se lee");
        assert_eq!(read, items);
        assert!(age < Duration::from_secs(5));
        // otro LIMIT → caché vencida pero aprovechable como respaldo
        let mut old: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        old["limit"] = json!(LIMIT - 4);
        fs::write(&file, old.to_string()).unwrap();
        let (stale_age, stale_items) = read_cache(&file).expect("sigue sirviendo de respaldo");
        assert!(stale_age >= TTL && stale_items == items);
        // criterio de orden distinto → caché descartada
        let mut v: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        v["sort"] = json!("OTRO");
        fs::write(&file, v.to_string()).unwrap();
        assert!(read_cache(&file).is_none());
        let _ = fs::remove_dir_all(dir);
    }
}

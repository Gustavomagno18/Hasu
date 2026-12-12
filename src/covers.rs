//! Búsqueda y caché ligera de carátulas para los menús de anime.
//!
//! ani-cli-mx entrega identificadores y títulos, pero no URLs de portadas.
//! Hasu consulta AniList en una única petición GraphQL por menú y descarga las
//! imágenes en un máximo de tres hilos. No se añade ninguna dependencia Rust:
//! se reutiliza `curl`, que ya forma parte de los requisitos de ani-cli-mx.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

const API_URL: &str = "https://graphql.anilist.co";
const MAX_LOOKUPS: usize = 30;
const MAX_FALLBACK_LOOKUPS: usize = 6;
const MAX_PARALLEL_DOWNLOADS: usize = 3;
const MAX_IMAGE_BYTES: u64 = 1_048_576;
const MAX_CACHE_BYTES: u64 = 128 * 1024 * 1024;
const MISS_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Busca las portadas y llama `on_cover` desde el hilo de trabajo cada vez que
/// hay una imagen disponible. `index` corresponde al orden de `titles`.
pub fn resolve_covers<F>(titles: Vec<String>, mut on_cover: F)
where
    F: FnMut(usize, PathBuf),
{
    if titles.is_empty() {
        return;
    }

    let cache = cache_dir();
    if fs::create_dir_all(&cache).is_err() {
        return;
    }
    trim_cache(&cache);

    // Deduplica por título para no consultar ni descargar dos veces la misma
    // portada cuando el proveedor repite una entrada.
    let mut unique = Vec::<(String, Vec<usize>)>::new();
    let mut positions = HashMap::<String, usize>::new();
    for (index, title) in titles.iter().enumerate() {
        let key = title_key(title);
        if key.is_empty() {
            continue;
        }
        if let Some(existing) = positions.get(&key).copied() {
            unique[existing].1.push(index);
        } else {
            if unique.len() >= MAX_LOOKUPS {
                break;
            }
            positions.insert(key, unique.len());
            unique.push((title.trim().to_string(), vec![index]));
        }
    }

    let mut pending = Vec::<(String, Vec<usize>, PathBuf)>::new();
    for (title, indices) in unique {
        let path = cache.join(format!("{}.img", stable_hash(&title)));
        if valid_image(&path) {
            for index in indices {
                on_cover(index, path.clone());
            }
        } else if !recent_miss(&cache, &title) {
            pending.push((title, indices, path));
        }
    }

    if pending.is_empty() {
        return;
    }

    let lookup_titles: Vec<String> = pending.iter().map(|(title, _, _)| title.clone()).collect();
    let Some(mut urls) = search_anilist(&lookup_titles) else {
        // Si AniList no responde, no marcamos los títulos como fallidos:
        // puede tratarse de un corte temporal de red.
        return;
    };

    // Segundo catálogo solo para los títulos que AniList no resolvió. Jikan
    // se consulta de forma conservadora (máximo seis títulos y respetando su
    // límite público de peticiones) para no convertir cada búsqueda en una
    // ráfaga de tráfico ni añadir dependencias.
    let missing: Vec<(usize, String)> = lookup_titles
        .iter()
        .enumerate()
        .filter(|(index, _)| !urls.contains_key(index))
        .take(MAX_FALLBACK_LOOKUPS)
        .map(|(index, title)| (index, title.clone()))
        .collect();
    for (position, (index, title)) in missing.iter().enumerate() {
        if let Some(url) = search_jikan(title) {
            urls.insert(*index, url);
        }
        if position + 1 < missing.len() {
            thread::sleep(Duration::from_millis(360));
        }
    }

    let mut jobs = VecDeque::new();
    for (query_index, (title, indices, path)) in pending.into_iter().enumerate() {
        match urls.get(&query_index) {
            Some(url) if allowed_image_url(url) => {
                jobs.push_back((indices, url.clone(), path));
            }
            _ => write_miss(&cache, &title),
        }
    }

    if jobs.is_empty() {
        return;
    }

    let jobs = Arc::new(Mutex::new(jobs));
    let (tx, rx) = mpsc::channel::<(Vec<usize>, Option<PathBuf>)>();
    let worker_count = MAX_PARALLEL_DOWNLOADS.min(
        jobs.lock().map(|queue| queue.len()).unwrap_or(0),
    );

    for _ in 0..worker_count {
        let jobs = Arc::clone(&jobs);
        let tx = tx.clone();
        thread::spawn(move || loop {
            let job = match jobs.lock() {
                Ok(mut queue) => queue.pop_front(),
                Err(_) => None,
            };
            let Some((indices, url, path)) = job else { break };
            let result = download_image(&url, &path).then_some(path);
            // Un fallo de descarga no se cachea: el CDN puede recuperarse
            // y así se reintentará en la próxima búsqueda.
            let _ = tx.send((indices, result));
        });
    }
    drop(tx);

    for (indices, path) in rx {
        if let Some(path) = path {
            for index in indices {
                on_cover(index, path.clone());
            }
        }
    }
    // Las descargas nuevas también cuentan para el límite de disco.
    trim_cache(&cache);
}

fn search_anilist(titles: &[String]) -> Option<HashMap<usize, String>> {
    if titles.is_empty() {
        return Some(HashMap::new());
    }

    // Varias búsquedas dentro de una única operación GraphQL: se evita una
    // petición HTTP independiente por cada fila del menú.
    let mut query = String::from("query {");
    for (index, title) in titles.iter().enumerate() {
        let escaped = serde_json::to_string(title).ok()?;
        query.push_str(&format!(
            " t{index}: Page(perPage: 10) {{ media(search: {escaped}, type: ANIME) {{ title {{ romaji english native }} synonyms coverImage {{ large medium }} }} }}"
        ));
    }
    query.push('}');
    let payload = json!({ "query": query }).to_string();

    let mut child = Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--silent",
            "--show-error",
            "--compressed",
            "--connect-timeout",
            "4",
            "--max-time",
            "12",
            "--user-agent",
            concat!("Hasu/", env!("CARGO_PKG_VERSION"), " (GTK desktop client)"),
            "--header",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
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
    let data = response.get("data")?.as_object()?;
    let mut found = HashMap::new();

    for (index, query_title) in titles.iter().enumerate() {
        let alias = format!("t{index}");
        let Some(media) = data
            .get(&alias)
            .and_then(|page| page.get("media"))
            .and_then(Value::as_array)
        else {
            continue;
        };

        if let Some(url) = choose_cover(query_title, media) {
            found.insert(index, url);
        }
    }

    Some(found)
}

fn choose_cover(query: &str, media: &[Value]) -> Option<String> {
    let mut candidates = Vec::<(f32, String)>::new();
    for item in media {
        let Some(url) = item
            .get("coverImage")
            .and_then(|cover| cover.get("large").or_else(|| cover.get("medium")))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if !allowed_image_url(url) {
            continue;
        }

        let Some(titles) = item.get("title") else { continue };
        let title_score = ["romaji", "english", "native"]
            .iter()
            .filter_map(|field| titles.get(*field).and_then(Value::as_str))
            .map(|candidate| title_similarity(query, candidate))
            .fold(0.0_f32, f32::max);
        let synonym_score = item
            .get("synonyms")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|candidate| title_similarity(query, candidate))
            .fold(0.0_f32, f32::max);
        candidates.push((title_score.max(synonym_score), url.to_string()));
    }

    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (best_score, best_url) = candidates.first()?;
    // El puntaje combina palabras y edición. Se exige una diferencia mínima
    // frente al segundo candidato para evitar confundir temporadas/remakes.
    if *best_score < 0.72 {
        return None;
    }
    if candidates.get(1).is_some_and(|second| second.0 >= *best_score - 0.06) {
        return None;
    }
    Some(best_url.clone())
}

/// Respaldo de MyAnimeList mediante Jikan. Solo se llama cuando AniList no
/// encontró una coincidencia confiable; no requiere clave ni crate HTTP.
fn search_jikan(query: &str) -> Option<String> {
    let output = Command::new("curl")
        .args([
            "--fail", "--location", "--proto", "=https", "--proto-redir", "=https", "--silent", "--compressed",
            "--connect-timeout", "3", "--max-time", "7",
            "--get", "--data-urlencode",
        ])
        .arg(format!("q={query}"))
        .args(["--data", "limit=5", "--data", "sfw=true", "https://api.jikan.moe/v4/anime"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let response: Value = serde_json::from_slice(&output.stdout).ok()?;
    let data = response.get("data")?.as_array()?;
    let mut candidates = Vec::<(f32, String)>::new();
    for item in data {
        let score = ["title", "title_english", "title_japanese"]
            .iter()
            .filter_map(|field| item.get(*field).and_then(Value::as_str))
            .map(|candidate| title_similarity(query, candidate))
            .chain(
                item.get("titles")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| entry.get("title").and_then(Value::as_str))
                    .map(|candidate| title_similarity(query, candidate)),
            )
            .fold(0.0_f32, f32::max);
        let url = item
            .get("images")
            .and_then(|images| images.get("jpg"))
            .and_then(|jpg| jpg.get("large_image_url").or_else(|| jpg.get("image_url")))
            .and_then(Value::as_str);
        if let Some(url) = url.filter(|url| allowed_image_url(url)) {
            candidates.push((score, url.to_string()));
        }
    }
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (score, url) = candidates.first()?;
    if *score < 0.72 || candidates.get(1).is_some_and(|second| second.0 >= *score - 0.06) {
        return None;
    }
    Some(url.clone())
}

fn title_similarity(left: &str, right: &str) -> f32 {
    let a = normalize_title(left);
    let b = normalize_title(right);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }

    // La similitud por palabras recupera traducciones/variantes donde el
    // orden o una palabra secundaria cambian, mientras Levenshtein conserva
    // tolerancia a errores tipográficos. No se fusionan palabras al limpiar
    // signos: "onepiece" y "one piece" quedan comparables por tokens.
    let a_words: std::collections::HashSet<&str> = a.split_whitespace().collect();
    let b_words: std::collections::HashSet<&str> = b.split_whitespace().collect();
    let common = a_words.intersection(&b_words).count() as f32;
    let token_score = if a_words.is_empty() || b_words.is_empty() {
        0.0
    } else {
        2.0 * common / (a_words.len() + b_words.len()) as f32
    };

    let compact_a: String = a.chars().filter(|c| !c.is_whitespace()).collect();
    let compact_b: String = b.chars().filter(|c| !c.is_whitespace()).collect();
    let a_chars: Vec<char> = compact_a.chars().collect();
    let b_chars: Vec<char> = compact_b.chars().collect();
    let max_len = a_chars.len().max(b_chars.len());
    let mut previous: Vec<usize> = (0..=b_chars.len()).collect();
    let mut current = vec![0; b_chars.len() + 1];
    for (i, a_char) in a_chars.iter().enumerate() {
        current[0] = i + 1;
        for (j, b_char) in b_chars.iter().enumerate() {
            let cost = usize::from(a_char != b_char);
            current[j + 1] = (current[j] + 1)
                .min(previous[j + 1] + 1)
                .min(previous[j] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    let edit_score = if max_len == 0 { 0.0 } else {
        1.0 - previous[b_chars.len()] as f32 / max_len as f32
    };
    let containment = if compact_a.contains(&compact_b) || compact_b.contains(&compact_a) {
        let shorter = compact_a.len().min(compact_b.len()) as f32;
        let longer = compact_a.len().max(compact_b.len()) as f32;
        if longer > 0.0 { shorter / longer } else { 0.0 }
    } else { 0.0 };
    (token_score * 0.65 + edit_score * 0.35).max(containment * 0.92)
}

fn normalize_title(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut pending_space = false;
    for c in value.chars().flat_map(char::to_lowercase).map(fold_latin_char) {
        if c.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            out.push(c);
            pending_space = false;
        } else {
            pending_space = true;
        }
    }
    out
}

fn fold_latin_char(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        other => other,
    }
}

pub(crate) fn allowed_image_url(url: &str) -> bool {
    url.starts_with("https://s4.anilist.co/file/anilistcdn/media/anime/cover/")
        || (url.starts_with("https://")
            && url.split('/').nth(2).is_some_and(|host| {
                host == "cdn.myanimelist.net"
            }))
}

pub(crate) fn download_image(url: &str, destination: &Path) -> bool {
    if !allowed_image_url(url) {
        return false;
    }
    let temporary = destination.with_extension(format!("{}.part", std::process::id()));
    let max_bytes = MAX_IMAGE_BYTES.to_string();
    let result = Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--silent",
            "--show-error",
            "--connect-timeout",
            "4",
            "--max-time",
            "10",
            "--max-filesize",
            max_bytes.as_str(),
            "--user-agent",
            concat!("Hasu/", env!("CARGO_PKG_VERSION"), " (GTK desktop client)"),
            "--output",
        ])
        .arg(&temporary)
        .arg(url)
        .stderr(Stdio::null())
        .status();

    let downloaded = result.is_ok_and(|status| status.success())
        && valid_image(&temporary)
        && fs::metadata(&temporary)
            .map(|metadata| metadata.len() <= MAX_IMAGE_BYTES)
            .unwrap_or(false);

    if downloaded {
        let _ = fs::remove_file(destination);
        fs::rename(&temporary, destination).is_ok()
    } else {
        let _ = fs::remove_file(&temporary);
        false
    }
}

/// Comprueba el tamaño y los primeros 12 bytes (firma del formato) sin cargar
/// la imagen entera en memoria.
pub(crate) fn valid_image(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else { return false };
    let Ok(metadata) = file.metadata() else { return false };
    if metadata.len() < 12 || metadata.len() > MAX_IMAGE_BYTES {
        return false;
    }
    let mut head = [0u8; 12];
    if file.read_exact(&mut head).is_err() {
        return false; // el archivo cambió entre medirlo y leerlo
    }
    has_image_signature(&head)
}

fn has_image_signature(head: &[u8; 12]) -> bool {
    head.starts_with(&[0xff, 0xd8, 0xff])
        || head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (&head[..4] == b"RIFF" && &head[8..12] == b"WEBP")
}

pub(crate) fn trim_cache(cache: &Path) {
    let Ok(entries) = fs::read_dir(cache) else { return };
    let mut images = Vec::<(SystemTime, PathBuf, u64)>::new();
    let mut total = 0_u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("miss") {
            if let Ok(metadata) = entry.metadata() {
                if metadata
                    .modified()
                    .ok()
                    .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                    .is_some_and(|age| age >= MISS_TTL)
                {
                    let _ = fs::remove_file(path);
                }
            }
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("img") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else { continue };
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let size = metadata.len();
        total = total.saturating_add(size);
        images.push((modified, path, size));
    }

    if total <= MAX_CACHE_BYTES {
        return;
    }
    images.sort_by_key(|(modified, _, _)| *modified);
    for (_, path, size) in images {
        let _ = fs::remove_file(path);
        total = total.saturating_sub(size);
        if total <= MAX_CACHE_BYTES * 3 / 4 {
            break;
        }
    }
}

/// Imágenes guardadas y su tamaño total en bytes (para la información de diagnóstico).
pub fn cache_usage() -> (usize, u64) {
    let Ok(entries) = fs::read_dir(cache_dir()) else { return (0, 0) };
    entries
        .flatten()
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("img"))
        .filter_map(|e| e.metadata().ok())
        .fold((0, 0), |(n, bytes), m| (n + 1, bytes + m.len()))
}

pub fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("hasu").join("covers")
}

fn title_key(title: &str) -> String {
    normalize_title(title)
}

fn stable_hash(value: &str) -> u64 {
    // FNV-1a: hash determinista entre ejecuciones y versiones de Rust.
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in normalize_title(value).bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn miss_path(cache: &Path, title: &str) -> PathBuf {
    cache.join(format!("{:016x}.miss", stable_hash(title)))
}

fn recent_miss(cache: &Path, title: &str) -> bool {
    let path = miss_path(cache, title);
    let Ok(metadata) = fs::metadata(path) else { return false };
    let Ok(modified) = metadata.modified() else { return false };
    SystemTime::now()
        .duration_since(modified)
        .map(|age| age < MISS_TTL)
        .unwrap_or(false)
}

fn write_miss(cache: &Path, title: &str) {
    let _ = fs::write(miss_path(cache, title), b"not-found");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valida_imagenes_por_firma_sin_cargarlas() {
        let dir = std::env::temp_dir().join(format!("hasu-img-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            fs::write(&path, bytes).unwrap();
            path
        };
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0; 32]);
        assert!(valid_image(&write("a.png", &png)));
        let mut jpg = vec![0xff, 0xd8, 0xff, 0xe0];
        jpg.extend_from_slice(&[0; 32]);
        assert!(valid_image(&write("a.jpg", &jpg)));
        let mut webp = b"RIFF\0\0\0\0WEBP".to_vec();
        webp.extend_from_slice(&[0; 8]);
        assert!(valid_image(&write("a.webp", &webp)));
        // demasiado corto (antes podía provocar un panic al indexar)
        assert!(!valid_image(&write("corto.png", b"\x89PNG\r\n\x1a\n")));
        assert!(!valid_image(&write("vacio.img", b"")));
        // texto con tamaño suficiente pero sin firma de imagen
        assert!(!valid_image(&write("html.img", b"<html>error 404 not found</html>")));
        assert!(!valid_image(&dir.join("no-existe.img")));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn normaliza_puntuacion_y_mayusculas() {
        assert_eq!(normalize_title("Steins;Gate"), "steins gate");
        assert_eq!(normalize_title("  SPY×FAMILY  "), "spy family");
        assert_eq!(normalize_title("El viaje de Chihiró"), "el viaje de chihiro");
    }

    #[test]
    fn compara_titulos_sin_distinguir_puntuacion() {
        assert_eq!(title_similarity("Steins;Gate", "Steins Gate"), 1.0);
        assert!(title_similarity("Naruto Shippuden", "Naruto Shippuden") > 0.99);
        assert!(title_similarity("Naruto Shippuden", "Naruto Shippuden Season 2") > 0.60);
        assert!(title_similarity("Naruto", "Bleach") < 0.5);
    }

    #[test]
    fn elige_solo_una_coincidencia_de_titulo_confiable() {
        let url = "https://s4.anilist.co/file/anilistcdn/media/anime/cover/medium/b123.jpg";
        let results = vec![
            json!({
                "title": { "romaji": "Naruto Shippuden", "english": "Naruto Shippuden", "native": null },
                "synonyms": [],
                "coverImage": { "medium": url }
            }),
            json!({
                "title": { "romaji": "Naruto", "english": "Naruto", "native": null },
                "synonyms": [],
                "coverImage": { "medium": "https://s4.anilist.co/file/anilistcdn/media/anime/cover/medium/b456.jpg" }
            }),
        ];
        assert_eq!(choose_cover("Naruto Shippuden", &results), Some(url.to_string()));
    }

    #[test]
    fn descarta_coincidencias_ambiguas() {
        let results = vec![
            json!({
                "title": { "romaji": "Fruits Basket", "english": "Fruits Basket", "native": null },
                "synonyms": [],
                "coverImage": { "medium": "https://s4.anilist.co/file/anilistcdn/media/anime/cover/medium/b123.jpg" }
            }),
            json!({
                "title": { "romaji": "Fruits Basket", "english": "Fruits Basket", "native": null },
                "synonyms": [],
                "coverImage": { "medium": "https://s4.anilist.co/file/anilistcdn/media/anime/cover/medium/b456.jpg" }
            }),
        ];
        assert_eq!(choose_cover("Fruits Basket", &results), None);
    }

    #[test]
    fn solo_acepta_portadas_de_anilist() {
        assert!(allowed_image_url(
            "https://s4.anilist.co/file/anilistcdn/media/anime/cover/medium/b123.jpg"
        ));
        assert!(allowed_image_url("https://cdn.myanimelist.net/images/anime/cover.jpg"));
        assert!(!allowed_image_url("https://example.com/cover.jpg"));
        assert!(!allowed_image_url("http://s4.anilist.co/cover.jpg"));
    }

    #[test]
    fn hash_estable_para_titulo_normalizado() {
        assert_eq!(stable_hash("Steins;Gate"), stable_hash("steins gate"));
    }
}

//! Análisis de las etiquetas que ani-cli-mx muestra en sus menús.

/// Como `str.title()` de Python: mayúscula tras cada carácter no alfabético.
pub fn title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_alpha = false;
    for c in s.chars() {
        if prev_alpha {
            out.extend(c.to_lowercase());
        } else {
            out.extend(c.to_uppercase());
        }
        prev_alpha = c.is_alphabetic();
    }
    out
}

/// Busca, de izquierda a derecha, un `[inner]` que termine justo al final de
/// `s` (con `inner` no vacío y sin `]`). `from` es el primer byte donde buscar.
fn trailing_bracket(s: &str, from: usize) -> Option<(usize, &str)> {
    if !s.ends_with(']') {
        return None;
    }
    let end = s.len() - 1;
    let mut start = from;
    if start >= end {
        return None;
    }
    while let Some(off) = s[start..end].find('[') {
        let pos = start + off;
        let inner = &s[pos + 1..end];
        if !inner.is_empty() && !inner.contains(']') {
            return Some((pos, inner));
        }
        start = pos + 1;
    }
    None
}

/// `[idioma] Título [fuente]` → (idioma, título, fuente).
fn parse_result(label: &str) -> Option<(&str, &str, &str)> {
    let rest = label.strip_prefix('[')?;
    let close = rest.find(']')?;
    let lang = &rest[..close];
    if lang.is_empty() {
        return None;
    }
    let after_lang = 1 + close + 1; // índice en `label` justo tras "]"
    let trimmed = label.trim_end();
    let (pos, src) = trailing_bracket(trimmed, after_lang)?;
    let title = label[after_lang..pos].trim();
    Some((lang, title, src))
}

/// Título y subtítulo de una fila de resultados o historial.
pub fn result_title(label: &str) -> (String, String) {
    if let Some((lang, title, src)) = parse_result(label) {
        return (title.to_string(), format!("{} · {}", title_case(lang), src));
    }
    let trimmed = label.trim_end();
    match trailing_bracket(trimmed, 0) {
        Some((pos, inner)) => (trimmed[..pos].trim_end().to_string(), inner.to_string()),
        None => (label.to_string(), String::new()),
    }
}

/// Título y subtítulo de una fila de episodios (`" *"` marca el último visto).
pub fn episode_title(label: &str) -> (String, String) {
    match label.strip_suffix(" *") {
        Some(t) => (t.to_string(), "Último que viste".to_string()),
        None => (label.to_string(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resultados_con_idioma_y_fuente() {
        assert_eq!(
            result_title("[ESPAÑOL] Naruto Shippuden [AnimeAV1]"),
            ("Naruto Shippuden".into(), "Español · AnimeAV1".into())
        );
        assert_eq!(
            result_title("[ENGLISH] Naruto: The Movie [AniDB]"),
            ("Naruto: The Movie".into(), "English · AniDB".into())
        );
    }

    #[test]
    fn solo_fuente_o_nada() {
        assert_eq!(result_title("Bleach  [JKAnime]"), ("Bleach".into(), "JKAnime".into()));
        assert_eq!(result_title("Solo título"), ("Solo título".into(), "".into()));
        assert_eq!(result_title("Vacío []"), ("Vacío []".into(), "".into()));
    }

    #[test]
    fn episodios() {
        assert_eq!(episode_title("Episodio 7 *"), ("Episodio 7".into(), "Último que viste".into()));
        assert_eq!(episode_title("Episodio 8"), ("Episodio 8".into(), "".into()));
    }

    #[test]
    fn title_case_como_python() {
        assert_eq!(title_case("ESPAÑOL"), "Español");
        assert_eq!(title_case("pt-br"), "Pt-Br");
    }
}

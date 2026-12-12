//! Ajustes de la pantalla de inicio, guardados en `~/.config/hasu/settings.json`
//! (mismas claves que la versión en Python, así que se conservan al migrar).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub media: u32,
    pub source: u32,
    pub quality: u32,
    pub dub: bool,
    pub continuous: bool,
}

impl Settings {
    pub fn load(path: &Path) -> Settings {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            if fs::create_dir_all(dir).is_err() {
                return;
            }
        }
        if let Ok(s) = serde_json::to_string(self) {
            // Archivo vecino + renombrar: un corte a mitad de escritura no
            // deja el archivo de ajustes truncado.
            let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
            if fs::write(&tmp, s).is_ok() && fs::rename(&tmp, path).is_err() {
                let _ = fs::remove_file(&tmp);
            }
        }
    }
}

/// `$XDG_CONFIG_HOME/hasu/settings.json` (o `~/.config/hasu/settings.json`).
pub fn config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))
        })
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("hasu").join("settings.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ida_y_vuelta_y_valores_por_defecto() {
        let dir = std::env::temp_dir().join(format!("hasu-set-{}", std::process::id()));
        let file = dir.join("hasu").join("settings.json");
        assert_eq!(Settings::load(&file), Settings::default());

        let s = Settings { media: 2, source: 1, quality: 3, dub: true, continuous: false };
        s.save(&file);
        assert_eq!(Settings::load(&file), s);

        // archivo de la versión Python con claves faltantes
        fs::write(&file, r#"{"media": 1, "dub": true}"#).unwrap();
        let l = Settings::load(&file);
        assert_eq!((l.media, l.source, l.dub), (1, 0, true));

        // archivo corrupto → valores por defecto
        fs::write(&file, "no es json").unwrap();
        assert_eq!(Settings::load(&file), Settings::default());
        let _ = fs::remove_dir_all(dir);
    }
}

//! Protocolo entre `hasu-dmenu` (el `dmenu` falso) y la aplicación.
//!
//! Una línea JSON por conexión en cada sentido, por un socket Unix:
//! `{"prompt": "...", "lines": ["1 foo", ...]}` → `{"choice": "1 foo"}` o
//! `{"choice": null}` si la persona cancela.

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub lines: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Reply {
    #[serde(default)]
    pub choice: Option<String>,
}

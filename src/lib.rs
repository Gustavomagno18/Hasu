//! Hasu: interfaz gráfica GTK4/libadwaita para ani-cli-mx.
//!
//! Esta biblioteca contiene todo lo que no depende de GTK (backend, protocolo
//! del `dmenu` falso, ajustes y análisis de etiquetas) para poder probarlo sin
//! entorno gráfico. La interfaz vive en el binario `hasu`.

pub mod backend;
pub mod covers;
pub mod history;
pub mod labels;
pub mod popular;
pub mod protocol;
pub mod settings;
pub mod shim;

pub const APP_ID: &str = "io.github.Gustavomagno18.Hasu";
pub const APP_NAME: &str = "Hasu";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

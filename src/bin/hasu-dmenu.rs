//! `dmenu` falso para ani-cli-mx (y un `fzf` de mentira cuando no hay uno real).
//!
//! Hasu crea enlaces simbólicos `dmenu` y `fzf` hacia este ejecutable en un
//! directorio temporal que pone delante en el PATH. El comportamiento depende
//! del nombre con el que se invoca (argv[0]).
//!
//! No enlaza GTK: se ejecuta en cada menú, así que arranca al instante y casi
//! no consume memoria.

use std::io::{stderr, stdin, stdout};
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut argv = std::env::args();
    let name = argv
        .next()
        .as_deref()
        .and_then(|a| Path::new(a).file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();

    // ani-cli-mx exige fzf al arrancar aunque con --dmenu nunca lo usa.
    if name == "fzf" {
        return ExitCode::from(1);
    }

    let args: Vec<String> = argv.collect();
    let sock = std::env::var("HASU_SOCK").ok();
    let code = hasu::shim::run(&args, stdin().lock(), sock.as_deref(), stdout().lock(), stderr().lock());
    ExitCode::from(code as u8)
}

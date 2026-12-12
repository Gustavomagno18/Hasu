//! Prueba de integración del backend sin GTK: usa `tests/mock-ani-cli-mx`, que
//! imita los menús de ani-cli-mx (mismas indicaciones y formato), y el binario
//! real `hasu-dmenu` por el socket Unix.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use async_channel::Receiver;
use hasu::backend::{Event, Kind, Menu, Session};

fn mock() -> String {
    format!("{}/tests/mock-ani-cli-mx", env!("CARGO_MANIFEST_DIR"))
}

fn dmenu() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_hasu-dmenu"))
}

fn next(rx: &Receiver<Event>) -> Option<Event> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match rx.try_recv() {
            Ok(ev) => return Some(ev),
            Err(async_channel::TryRecvError::Closed) => return None,
            Err(async_channel::TryRecvError::Empty) => {
                assert!(Instant::now() < deadline, "tiempo agotado esperando un evento");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// Salta los mensajes de estado hasta el siguiente menú.
fn next_menu(rx: &Receiver<Event>) -> Menu {
    loop {
        match next(rx).expect("el canal se cerró antes de tiempo") {
            Event::Menu(m) => return m,
            Event::Status(_) => continue,
            Event::Exit { code, .. } => panic!("salió con código {code} sin mostrar menú"),
        }
    }
}

#[test]
fn recorrido_completo() {
    let (tx, rx) = async_channel::unbounded();
    let session = Session::start(&mock(), &[], &dmenu(), tx).expect("arranca");

    // resultados
    let m = next_menu(&rx);
    assert_eq!(m.kind(), Kind::Results);
    assert_eq!(m.rows.len(), 6);
    assert!(m.rows[3].is_nav() && m.rows[5].is_nav());
    assert_eq!(m.rows[0].label, "[ESPAÑOL] Naruto [JKAnime]");
    let pick = m.rows[0].clone();
    m.answer(&pick);

    // episodios
    let m = next_menu(&rx);
    assert_eq!(m.kind(), Kind::Episodes);
    assert_eq!(m.rows.len(), 41);
    let ep3 = m.rows[2].clone();
    assert_eq!(ep3.label, "Episodio 3");
    m.answer(&ep3);

    // reproductor
    let m = next_menu(&rx);
    assert_eq!(m.kind(), Kind::Player);
    assert!(m.prompt.starts_with("Reproduciendo episodio 3"));
    // «atrás» = Esc: el script vuelve a episodios
    m.cancel();
    assert!(m.answered());

    let m = next_menu(&rx);
    assert_eq!(m.kind(), Kind::Episodes);
    // descartar el menú sin responder también cancela → vuelve a resultados
    drop(m);

    let m = next_menu(&rx);
    assert_eq!(m.kind(), Kind::Results);
    let salir = m.rows.iter().find(|r| r.label == "Salir").unwrap().clone();
    m.answer(&salir);

    // el script termina solo
    loop {
        match next(&rx).expect("evento de salida") {
            Event::Exit { code, .. } => {
                assert_eq!(code, 0);
                break;
            }
            Event::Status(_) => {}
            Event::Menu(_) => panic!("no debería haber más menús"),
        }
    }
    // los mensajes de estado quedaron en el registro
    let log = session.log();
    assert!(log.iter().any(|l| l == "Buscando animes..."), "log: {log:?}");
    assert!(log.iter().any(|l| l.starts_with("Reproduciendo episodio 3")), "log: {log:?}");
}

#[test]
fn stop_termina_sin_evento_de_salida() {
    let (tx, rx) = async_channel::unbounded();
    let session = Session::start(&mock(), &[], &dmenu(), tx).expect("arranca");
    let m = next_menu(&rx);
    assert_eq!(m.kind(), Kind::Results);
    session.stop();
    session.stop(); // idempotente
    drop(m);

    // Tras `stop` no debe llegar Event::Exit; el canal acaba cerrándose.
    loop {
        match next(&rx) {
            None => break,
            Some(Event::Exit { .. }) => panic!("no debe haber evento de salida tras stop()"),
            Some(_) => {}
        }
    }
}

#[test]
fn error_si_no_existe_el_dmenu_falso() {
    let (tx, _rx) = async_channel::unbounded();
    let r = Session::start(&mock(), &[], &PathBuf::from("/nonexistent/hasu-dmenu"), tx);
    assert!(r.is_err());
}

/// Un script que ignora SIGTERM (como uno atascado en un comando largo) debe
/// terminar igualmente: tras el plazo se fuerza el cierre con SIGKILL.
#[test]
fn stop_and_wait_fuerza_el_cierre_si_ignora_sigterm() {
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!("hasu-term-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("terco");
    // `exec` conserva la disposición SIG_IGN de SIGTERM
    std::fs::write(&script, "#!/bin/sh\ntrap '' TERM\nexec sleep 30\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let (tx, _rx) = async_channel::unbounded();
    let session = Session::start(script.to_str().unwrap(), &[], &dmenu(), tx).expect("arranca");
    std::thread::sleep(Duration::from_millis(300)); // que llegue al exec
    assert!(!session.has_exited());

    let started = Instant::now();
    session.stop_and_wait(Duration::from_millis(600));
    assert!(started.elapsed() < Duration::from_secs(5), "no debe quedarse esperando");
    // el hilo que espera al proceso marca la salida casi al instante
    let deadline = Instant::now() + Duration::from_secs(3);
    while !session.has_exited() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(session.has_exited(), "el proceso debía haber muerto por SIGKILL");
    let _ = std::fs::remove_dir_all(dir);
}

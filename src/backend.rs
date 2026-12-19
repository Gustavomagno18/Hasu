//! Conexión con ani-cli-mx.
//!
//! Idea: ani-cli-mx ya sabe buscar, listar episodios y resolver el stream. Lo
//! ejecutamos con `--dmenu` y ponemos delante en el PATH un `dmenu` falso
//! (`hasu-dmenu`). Cada menú que ani-cli-mx quiere mostrar llega a la interfaz
//! como un [`Event::Menu`]; la respuesta de la persona vuelve al script como si
//! fuera dmenu. No se reescribe ningún scraper.
//!
//! Este módulo no depende de GTK: los eventos viajan por un canal y la
//! interfaz los consume en su hilo principal.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use async_channel::Sender;

use crate::protocol::{Reply, Request};

/// Máximo de líneas del registro que se conservan en memoria.
const MAX_LOG_LINES: usize = 2000;

/// Tiempo que se le da a ani-cli-mx para limpiar tras `SIGTERM` antes de
/// forzar el cierre con `SIGKILL`. Su limpieza cierra el reproductor, así que
/// no conviene ser impaciente.
const KILL_GRACE: Duration = Duration::from_secs(5);

/// Filas de navegación o de modo CLI que no aplican en la interfaz gráfica.
const NAV_LABELS: [&str; 9] = [
    "buscar de nuevo",
    "volver al inicio",
    "salir",
    "volver a resultados",
    "volver a continuar viendo",
    "buscar contenido",
    "buscar otro anime",
    "cerrar el reproductor anterior",
    "no cerrar el reproductor anterior",
];

/// Ruta de `ani-cli-mx`: `$HASU_CLI` o la primera que haya en el PATH.
pub fn find_cli() -> Option<String> {
    match std::env::var("HASU_CLI") {
        Ok(v) if !v.is_empty() => Some(v),
        _ => which("ani-cli-mx").map(|p| p.to_string_lossy().into_owned()),
    }
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false))
}

/// Ubica `hasu-dmenu`: `$HASU_DMENU` o junto al ejecutable actual.
pub fn find_dmenu_exe() -> io::Result<PathBuf> {
    if let Some(p) = std::env::var_os("HASU_DMENU").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let exe = std::env::current_exe()?;
    let dir = exe.parent().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "sin directorio"))?;
    let candidate = dir.join("hasu-dmenu");
    if candidate.exists() {
        Ok(candidate)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no encuentro hasu-dmenu junto a {}", exe.display()),
        ))
    }
}

/// Quita secuencias ANSI/de terminal y caracteres de control, y recorta espacios.
pub fn clean(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            0x1b => {
                // CSI: ESC [ params(0-9;<=>?)* intermedios( -/)* final(@-~)
                if b.get(i + 1) == Some(&b'[') {
                    let mut j = i + 2;
                    while j < b.len() && matches!(b[j], b'0'..=b'9' | b';' | b'<'..=b'?') {
                        j += 1;
                    }
                    while j < b.len() && (0x20..=0x2f).contains(&b[j]) {
                        j += 1;
                    }
                    if j < b.len() && (0x40..=0x7e).contains(&b[j]) {
                        i = j + 1;
                        continue;
                    }
                }
                // OSC: ESC ] ... (BEL o ESC \)
                if b.get(i + 1) == Some(&b']') {
                    let mut j = i + 2;
                    while j < b.len() {
                        if b[j] == 0x07 {
                            j += 1;
                            break;
                        }
                        if b[j] == 0x1b && b.get(j + 1) == Some(&b'\\') {
                            j += 2;
                            break;
                        }
                        j += 1;
                    }
                    i = j;
                    continue;
                }
                // ESC ( X / ESC ) X
                if matches!(b.get(i + 1), Some(b'(' | b')')) && b.get(i + 2).is_some() {
                    i += 3;
                    continue;
                }
                // Secuencia corta de 2 bytes (ej. ESC 7, ESC 8, ESC =, ESC >)
                if b.get(i + 1).is_some_and(|c| (0x20..=0x7e).contains(c)) {
                    // Solo si no es texto normal tras un ESC suelto (ej. "ESC suelto \x1b y sigue")
                    if matches!(b.get(i + 1), Some(b'7' | b'8' | b'=' | b'>' | b'c' | b'D' | b'E' | b'M')) {
                        i += 2;
                        continue;
                    }
                }
                out.push(b[i]);
                i += 1;
            }
            b'\r' => i += 1,
            c if c < 0x20 && c != b'\t' => i += 1,
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    // Solo se descartaron bytes ASCII, así que sigue siendo UTF-8 válido.
    String::from_utf8_lossy(&out).trim().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub index: String,
    pub label: String,
    /// Línea completa, tal cual la espera ani-cli-mx.
    pub raw: String,
}

impl Row {
    pub fn is_nav(&self) -> bool {
        let l = self.label.trim().to_lowercase();
        NAV_LABELS.contains(&l.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Episodes,
    Player,
    History,
    Source,
    Results,
    Generic(String),
}

type Responder = Box<dyn FnOnce(Option<String>) + Send>;

/// Un menú pendiente de ani-cli-mx. Se responde una sola vez; si se descarta
/// sin responder, se cancela (como pulsar Esc en dmenu).
pub struct Menu {
    pub prompt: String,
    pub rows: Vec<Row>,
    responder: RefCell<Option<Responder>>,
}

impl Menu {
    pub fn new(prompt: &str, lines: &[String], responder: impl FnOnce(Option<String>) + Send + 'static) -> Menu {
        let rows = lines
            .iter()
            .map(|ln| {
                let (idx, label) = ln.split_once(' ').unwrap_or((ln.as_str(), ""));
                let label = label.trim();
                Row {
                    index: idx.to_string(),
                    label: if label.is_empty() { idx.to_string() } else { label.to_string() },
                    raw: ln.clone(),
                }
            })
            .collect();
        Menu {
            prompt: prompt.trim().to_string(),
            rows,
            responder: RefCell::new(Some(Box::new(responder))),
        }
    }

    pub fn kind(&self) -> Kind {
        let p = self.prompt.to_lowercase();
        if p.starts_with("selecciona episodio") {
            Kind::Episodes
        } else if p.starts_with("reproduciendo") {
            Kind::Player
        } else if p.starts_with("continuar viendo") {
            Kind::History
        } else if p.starts_with("selecciona fuente") {
            Kind::Source
        } else if p.starts_with("selecciona") {
            Kind::Results
        } else {
            Kind::Generic(p)
        }
    }

    pub fn answered(&self) -> bool {
        self.responder.borrow().is_none()
    }

    pub fn answer(&self, row: &Row) {
        self.send(Some(row.raw.clone()));
    }

    pub fn answer_text(&self, text: &str) {
        self.send(Some(text.to_string()));
    }

    pub fn cancel(&self) {
        self.send(None);
    }

    fn send(&self, choice: Option<String>) {
        if let Some(r) = self.responder.borrow_mut().take() {
            r(choice);
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Lo que una sesión comunica a la interfaz.
pub enum Event {
    /// ani-cli-mx pide elegir algo.
    Menu(Menu),
    /// Línea de progreso (stdout/stderr de ani-cli-mx).
    Status(String),
    /// ani-cli-mx terminó por su cuenta (no se emite tras `stop`).
    Exit { code: i32, tail: Vec<String> },
}

struct Shared {
    closed: AtomicBool,
    exited: AtomicBool,
    pid: AtomicI32,
    log: Mutex<VecDeque<String>>,
    tmp: Mutex<Option<PathBuf>>,
    sock: PathBuf,
    dmenu_path: String,
}

impl Shared {
    fn push_log(&self, line: &str) {
        let mut log = self.log.lock().unwrap();
        if log.len() >= MAX_LOG_LINES {
            log.pop_front();
        }
        log.push_back(line.to_string());
    }

    /// Pide al script que termine (su `trap` limpia y cierra el reproductor).
    fn terminate(&self) {
        let pid = self.pid.load(Ordering::SeqCst);
        if pid > 0 && !self.exited.load(Ordering::SeqCst) {
            // SAFETY: kill(2) con un pid propio y una señal válida.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }

    /// Espera hasta `grace` a que el proceso termine; si no lo hace, lo mata.
    /// Un `trap` de shell no corre mientras hay un comando largo en primer
    /// plano, así que sin esto el script podría quedar huérfano.
    fn kill_if_still_running(&self, grace: Duration) {
        let deadline = std::time::Instant::now() + grace;
        while !self.exited.load(Ordering::SeqCst) {
            if std::time::Instant::now() >= deadline {
                let pid = self.pid.load(Ordering::SeqCst);
                if pid > 0 {
                    // SAFETY: kill(2) con un pid propio y una señal válida.
                    unsafe {
                        libc::kill(pid, libc::SIGKILL);
                    }
                }
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn teardown(&self) {
        let tmp = self.tmp.lock().unwrap().take();
        if let Some(dir) = tmp {
            // Despierta al hilo que espera conexiones para que termine.
            let _ = UnixStream::connect(&self.sock);
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Una ejecución de ani-cli-mx y su canal de menús.
pub struct Session {
    shared: Arc<Shared>,
}

impl Session {
    /// Lanza `cli --dmenu <args>` y empieza a enviar eventos por `tx`.
    pub fn start(cli: &str, args: &[String], dmenu_exe: &Path, tx: Sender<Event>) -> io::Result<Session> {
        if !dmenu_exe.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no existe {}", dmenu_exe.display()),
            ));
        }
        let tmp = make_private_dir()?;
        match Self::start_in(&tmp, cli, args, dmenu_exe, tx) {
            Ok(s) => Ok(s),
            Err(e) => {
                let _ = fs::remove_dir_all(&tmp);
                Err(e)
            }
        }
    }

    fn start_in(tmp: &Path, cli: &str, args: &[String], dmenu_exe: &Path, tx: Sender<Event>) -> io::Result<Session> {
        let bindir = tmp.join("bin");
        fs::create_dir(&bindir)?;
        let dmenu = bindir.join("dmenu");
        std::os::unix::fs::symlink(dmenu_exe, &dmenu)?;
        if which("fzf").is_none() {
            std::os::unix::fs::symlink(dmenu_exe, bindir.join("fzf"))?;
        }

        let sock = tmp.join("menu.sock");
        let listener = UnixListener::bind(&sock)?;

        let shared = Arc::new(Shared {
            closed: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            pid: AtomicI32::new(0),
            log: Mutex::new(VecDeque::new()),
            tmp: Mutex::new(Some(tmp.to_path_buf())),
            sock: sock.clone(),
            dmenu_path: dmenu.to_string_lossy().into_owned(),
        });

        let path = format!(
            "{}:{}",
            bindir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut cmd = Command::new(cli);
        cmd.arg("--dmenu")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("PATH", path)
            .env("HASU_SOCK", &sock);
        if std::env::var_os("TERM").is_none() {
            cmd.env("TERM", "xterm");
        }
        let mut child = cmd.spawn()?;
        shared.pid.store(child.id() as i32, Ordering::SeqCst);

        // Hilo que acepta las conexiones de los `dmenu` falsos.
        {
            let shared = Arc::clone(&shared);
            let tx = tx.clone();
            thread::spawn(move || {
                for conn in listener.incoming() {
                    if shared.closed.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(conn) = conn {
                        let shared = Arc::clone(&shared);
                        let tx = tx.clone();
                        thread::spawn(move || handle_connection(conn, &shared, &tx));
                    }
                }
            });
        }

        // Lectores de stdout / stderr.
        let (done_tx, done_rx) = mpsc::channel::<()>();
        if let Some(out) = child.stdout.take() {
            spawn_reader(out, &shared, &tx, done_tx.clone());
        }
        if let Some(err) = child.stderr.take() {
            spawn_reader(err, &shared, &tx, done_tx.clone());
        }
        drop(done_tx);

        // Hilo que espera a que termine el proceso.
        {
            let shared = Arc::clone(&shared);
            thread::spawn(move || {
                let status = child.wait();
                shared.exited.store(true, Ordering::SeqCst);
                // Si mpv heredó las tuberías, los lectores no terminan: no esperar más de 1 s.
                for _ in 0..2 {
                    let _ = done_rx.recv_timeout(Duration::from_secs(1));
                }
                let code = match status {
                    Ok(s) => s.code().unwrap_or_else(|| -s.signal().unwrap_or(0)),
                    Err(_) => -1,
                };
                let was_closed = shared.closed.swap(true, Ordering::SeqCst);
                shared.teardown();
                if !was_closed {
                    let tail = {
                        let log = shared.log.lock().unwrap();
                        log.iter().rev().take(3).rev().cloned().collect()
                    };
                    let _ = tx.send_blocking(Event::Exit { code, tail });
                }
            });
        }

        Ok(Session { shared })
    }

    /// Termina ani-cli-mx sin bloquear: `SIGTERM` (su trap limpia y cierra el
    /// reproductor rastreado) y, si a los 5 s sigue vivo, `SIGKILL`.
    pub fn stop(&self) {
        if self.shared.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.shared.terminate();
        self.shared.teardown();
        let shared = Arc::clone(&self.shared);
        thread::spawn(move || shared.kill_if_still_running(KILL_GRACE));
    }

    /// Como [`Session::stop`], pero espera hasta `grace` y fuerza el cierre si
    /// hace falta. Para el cierre de la aplicación: un hilo de respaldo no
    /// sobreviviría a la salida del proceso.
    pub fn stop_and_wait(&self, grace: Duration) {
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.terminate();
        self.shared.teardown();
        self.shared.kill_if_still_running(grace);
    }

    /// ¿Ya terminó el proceso de ani-cli-mx?
    pub fn has_exited(&self) -> bool {
        self.shared.exited.load(Ordering::SeqCst)
    }

    /// Copia del registro de ani-cli-mx.
    pub fn log(&self) -> Vec<String> {
        self.shared.log.lock().unwrap().iter().cloned().collect()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

fn make_private_dir() -> io::Result<PathBuf> {
    let base = std::env::temp_dir();
    let pid = std::process::id();
    for n in 0u32..100 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let dir = base.join(format!("hasu-{pid}-{nanos:08x}{n}"));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "no se pudo crear un directorio temporal"))
}

fn spawn_reader<R: Read + Send + 'static>(stream: R, shared: &Arc<Shared>, tx: &Sender<Event>, done: mpsc::Sender<()>) {
    let shared = Arc::clone(shared);
    let tx = tx.clone();
    thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let text = String::from_utf8_lossy(&buf);
            // Las barras de progreso usan \r: cada tramo cuenta como una línea.
            for seg in text.split('\r') {
                let line = clean(seg);
                // `command -v dmenu` del script imprime nuestra ruta falsa.
                if line.is_empty() || line == shared.dmenu_path {
                    continue;
                }
                shared.push_log(&line);
                if shared.closed.load(Ordering::SeqCst) {
                    continue;
                }
                if tx.send_blocking(Event::Status(line)).is_err() {
                    return;
                }
            }
        }
        let _ = done.send(());
    });
}

fn handle_connection(conn: UnixStream, shared: &Shared, tx: &Sender<Event>) {
    let Ok(read_half) = conn.try_clone() else { return };
    let mut line = String::new();
    if BufReader::new(read_half).read_line(&mut line).is_err() {
        return;
    }
    let req: Request = match serde_json::from_str(if line.trim().is_empty() { "{}" } else { &line }) {
        Ok(r) => r,
        Err(_) => return,
    };

    let mut writer = conn;
    let menu = Menu::new(&req.prompt, &req.lines, move |choice| {
        if let Ok(mut bytes) = serde_json::to_vec(&Reply { choice }) {
            bytes.push(b'\n');
            let _ = writer.write_all(&bytes);
            let _ = writer.flush();
        }
        let _ = writer.shutdown(Shutdown::Both);
    });
    if shared.closed.load(Ordering::SeqCst) {
        return; // al soltar el menú se cancela
    }
    let _ = tx.send_blocking(Event::Menu(menu));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc as std_mpsc;

    #[test]
    fn limpia_ansi_y_retornos() {
        assert_eq!(clean("\x1b[32mhola\x1b[0m\r"), "hola");
        assert_eq!(clean("  \x1b[2K\x1b[1;33mBuscando…\x1b(B  "), "Buscando…");
        assert_eq!(clean("ESC suelto \x1b y sigue"), "ESC suelto \x1b y sigue");
        assert_eq!(clean("\x1b7\x1b8\x1b]0;titulo\x07texto\x08"), "texto");
    }

    #[test]
    fn tipos_de_menu() {
        let k = |p: &str| Menu::new(p, &[], |_| {}).kind();
        assert_eq!(k("Selecciona episodio (* ultimo visto): "), Kind::Episodes);
        assert_eq!(k("Reproduciendo episodio 3 de X"), Kind::Player);
        assert_eq!(k("Continuar viendo: "), Kind::History);
        assert_eq!(k("Selecciona fuente: "), Kind::Source);
        assert_eq!(k("Selecciona Anime: "), Kind::Results);
        assert_eq!(k("Otra cosa"), Kind::Generic("otra cosa".into()));
    }

    #[test]
    fn filas_y_navegacion() {
        let lines = vec![
            "1 [ES] Naruto [JK]".to_string(),
            "4 Buscar de nuevo".to_string(),
            "7".to_string(),
            "8 Cerrar el reproductor anterior".to_string(),
            "9 No cerrar el reproductor anterior".to_string(),
        ];
        let m = Menu::new("Selecciona: ", &lines, |_| {});
        assert_eq!(m.rows[0].label, "[ES] Naruto [JK]");
        assert!(!m.rows[0].is_nav());
        assert!(m.rows[1].is_nav());
        assert_eq!(m.rows[2].label, "7");
        assert_eq!(m.rows[2].raw, "7");
        assert!(m.rows[3].is_nav());
        assert!(m.rows[4].is_nav());
    }

    #[test]
    fn menu_responde_una_sola_vez_y_cancela_al_soltar() {
        let (tx, rx) = std_mpsc::channel();
        let m = Menu::new("p", &["1 a".to_string()], move |c| tx.send(c).unwrap());
        assert!(!m.answered());
        let row = m.rows[0].clone();
        m.answer(&row);
        m.answer(&row);
        m.cancel();
        assert!(m.answered());
        assert_eq!(rx.try_recv().unwrap(), Some("1 a".to_string()));
        assert!(rx.try_recv().is_err());
        drop(m);
        assert!(rx.try_recv().is_err());

        let (tx, rx) = std_mpsc::channel();
        drop(Menu::new("p", &[], move |c| tx.send(c).unwrap()));
        assert_eq!(rx.try_recv().unwrap(), None);
    }
}

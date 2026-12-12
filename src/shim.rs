//! Lógica del `dmenu` falso que ani-cli-mx ejecuta con `--dmenu`.
//!
//! ani-cli-mx llama a `dmenu -l 20 -p "<prompt>"` y le pasa las opciones por
//! stdin ("<n> <etiqueta>" por línea). Esto reenvía la petición a Hasu por un
//! socket Unix y devuelve por stdout la línea elegida. Si la persona cancela,
//! sale con código 1 (igual que dmenu al pulsar Esc).

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;

use crate::protocol::{Reply, Request};

/// Opciones de dmenu que reciben un argumento y que aquí se ignoran.
const IGNORED_WITH_VALUE: [&str; 7] = ["-l", "-fn", "-nb", "-nf", "-sb", "-sf", "-m"];

/// Extrae el valor de `-p` (el texto de la indicación) de los argumentos.
pub fn parse_prompt<S: AsRef<str>>(args: &[S]) -> String {
    let mut prompt = String::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_ref();
        if a == "-p" && i + 1 < args.len() {
            prompt = args[i + 1].as_ref().to_string();
            i += 2;
        } else if IGNORED_WITH_VALUE.contains(&a) && i + 1 < args.len() {
            i += 2;
        } else {
            i += 1;
        }
    }
    prompt
}

/// Líneas no vacías de la entrada estándar.
pub fn parse_lines(input: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(input)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

/// Ejecuta el shim. Devuelve el código de salida del proceso.
pub fn run<S: AsRef<str>>(
    args: &[S],
    mut stdin: impl Read,
    sock_path: Option<&str>,
    mut stdout: impl Write,
    mut stderr: impl Write,
) -> i32 {
    let prompt = parse_prompt(args);
    let mut raw = Vec::new();
    let _ = stdin.read_to_end(&mut raw);
    let lines = parse_lines(&raw);

    let Some(sock_path) = sock_path.filter(|s| !s.is_empty()) else {
        let _ = writeln!(stderr, "HASU_SOCK no está definido");
        return 2;
    };

    let Ok(mut stream) = UnixStream::connect(sock_path) else {
        return 1;
    };
    let Ok(mut payload) = serde_json::to_vec(&Request { prompt, lines }) else {
        return 1;
    };
    payload.push(b'\n');
    if stream.write_all(&payload).is_err() {
        return 1;
    }

    let mut reply_line = String::new();
    if BufReader::new(stream).read_line(&mut reply_line).is_err() {
        return 1;
    }
    let reply: Reply = if reply_line.trim().is_empty() {
        Reply::default()
    } else {
        match serde_json::from_str(&reply_line) {
            Ok(r) => r,
            Err(_) => return 1,
        }
    };
    match reply.choice {
        Some(choice) => {
            let _ = writeln!(stdout, "{choice}");
            0
        }
        None => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_y_opciones_ignoradas() {
        let args = ["-l", "20", "-p", "Selecciona Anime: ", "-fn", "mono"];
        assert_eq!(parse_prompt(&args), "Selecciona Anime: ");
        assert_eq!(parse_prompt::<&str>(&[]), "");
        // -p sin valor se ignora
        assert_eq!(parse_prompt(&["-p"]), "");
    }

    #[test]
    fn lineas_sin_vacias() {
        let v = parse_lines(b"1 uno\n\n   \n2 dos\r\n");
        assert_eq!(v, vec!["1 uno", "2 dos"]);
    }

    #[test]
    fn sin_socket_sale_con_2() {
        let mut err = Vec::new();
        let code = run(&["-p", "x"], &b""[..], None, Vec::new(), &mut err);
        assert_eq!(code, 2);
        assert!(String::from_utf8_lossy(&err).contains("HASU_SOCK"));
    }

    #[test]
    fn socket_inexistente_sale_con_1() {
        let code = run(
            &["-p", "x"],
            &b"1 a\n"[..],
            Some("/nonexistent/hasu.sock"),
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(code, 1);
    }
}

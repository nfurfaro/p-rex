//! Terminal shell: raw mode, capability probing, key decoding, kitty graphics.

use pom::render::Rgb;
use std::io::{self, Write};
use std::os::fd::RawFd;
use std::time::{Duration, Instant};

const STDIN: RawFd = 0;
const STDOUT: RawFd = 1;

/// Raw mode + alternate screen for the lifetime of the value.
pub struct RawTerm {
    orig: libc::termios,
}

impl RawTerm {
    pub fn enter() -> io::Result<RawTerm> {
        unsafe {
            if libc::isatty(STDIN) != 1 || libc::isatty(STDOUT) != 1 {
                return Err(io::Error::other("pom needs a terminal (run it in a Rex pane)"));
            }
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(STDIN, &mut t) != 0 {
                return Err(io::Error::last_os_error());
            }
            let orig = t;
            libc::cfmakeraw(&mut t);
            t.c_oflag |= libc::OPOST | libc::ONLCR; // keep \n → \r\n for our own output
            if libc::tcsetattr(STDIN, libc::TCSANOW, &t) != 0 {
                return Err(io::Error::last_os_error());
            }
            let raw = RawTerm { orig };
            // Alt screen, hide cursor, no autowrap, clear.
            write_all(b"\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[2J")?;
            Ok(raw)
        }
    }
}

impl Drop for RawTerm {
    fn drop(&mut self) {
        restore(&self.orig);
    }
}

fn restore(orig: &libc::termios) {
    let _ = write_all(b"\x1b_Ga=d,d=A,q=2\x1b\\\x1b[?7h\x1b[?25h\x1b[?1049l");
    unsafe {
        libc::tcsetattr(STDIN, libc::TCSANOW, orig);
    }
}

pub fn write_all(bytes: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(bytes)?;
    out.flush()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    /// Cell size in pixels as the terminal reports it (may be logical points).
    pub cell_w: u16,
    pub cell_h: u16,
}

pub fn size(fallback_cell: Option<(u16, u16)>) -> io::Result<Size> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(STDOUT, libc::TIOCGWINSZ, &mut ws) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let (cols, rows) = (ws.ws_col.max(1), ws.ws_row.max(1));
    let (cw, ch) = if ws.ws_xpixel > 0 && ws.ws_ypixel > 0 {
        (ws.ws_xpixel / cols, ws.ws_ypixel / rows)
    } else {
        fallback_cell.unwrap_or((8, 16))
    };
    Ok(Size { cols, rows, cell_w: cw.max(1), cell_h: ch.max(1) })
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Caps {
    pub graphics: bool,
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub cell: Option<(u16, u16)>,
}

/// Ask the terminal what it can do. DA1 goes last; every terminal answers it,
/// so its reply marks the end of the answers we'll get.
pub fn probe() -> io::Result<Caps> {
    write_all(b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[16t\x1b[c")?;
    let mut buf = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        if !poll_stdin(Duration::from_millis(50))? {
            continue;
        }
        let mut chunk = [0u8; 1024];
        let n = unsafe { libc::read(STDIN, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n <= 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n as usize]);
        if find_da1(&buf) {
            break;
        }
    }
    Ok(parse_caps(&buf))
}

/// Is there a complete primary device attributes reply, `ESC [ ? digits/; c`?
fn find_da1(buf: &[u8]) -> bool {
    (0..buf.len()).any(|i| {
        if !buf[i..].starts_with(b"\x1b[?") {
            return false;
        }
        let params = buf[i + 3..].iter().take_while(|b| b.is_ascii_digit() || **b == b';').count();
        buf.get(i + 3 + params) == Some(&b'c')
    })
}

pub fn parse_caps(buf: &[u8]) -> Caps {
    let s = String::from_utf8_lossy(buf);
    Caps {
        graphics: s.contains("\x1b_Gi=31;OK"),
        fg: osc_color(&s, "\x1b]10;"),
        bg: osc_color(&s, "\x1b]11;"),
        cell: s.find("\x1b[6;").and_then(|i| {
            let rest = &s[i + 4..];
            let end = rest.find('t')?;
            let mut it = rest[..end].split(';');
            let h: u16 = it.next()?.parse().ok()?;
            let w: u16 = it.next()?.parse().ok()?;
            (w > 0 && h > 0).then_some((w, h))
        }),
    }
}

fn osc_color(s: &str, prefix: &str) -> Option<Rgb> {
    let i = s.find(prefix)?;
    let rest = &s[i + prefix.len()..];
    let rest = rest.strip_prefix("rgb:")?;
    let end = rest.find(['\x1b', '\x07'])?;
    let mut parts = rest[..end].split('/');
    let mut comp = || -> Option<f32> {
        let p = parts.next()?;
        let v = u32::from_str_radix(p, 16).ok()?;
        let max = (1u32 << (4 * p.len() as u32)) - 1;
        Some(v as f32 / max as f32)
    };
    Some(Rgb(comp()?, comp()?, comp()?))
}

pub fn poll_stdin(timeout: Duration) -> io::Result<bool> {
    let mut fds = libc::pollfd { fd: STDIN, events: libc::POLLIN, revents: 0 };
    let r = unsafe { libc::poll(&mut fds, 1, timeout.as_millis() as libc::c_int) };
    if r < 0 {
        let e = io::Error::last_os_error();
        if e.kind() == io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(e);
    }
    Ok(r > 0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Esc,
    CtrlC,
    CtrlU,
    Other,
}

/// Decode a chunk of input. Escape sequences other than a lone ESC are dropped.
pub fn decode_keys(bytes: &[u8]) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            0x1b => {
                if i + 1 >= bytes.len() {
                    keys.push(Key::Esc);
                    i += 1;
                } else {
                    // CSI / SS3 / OSC / APC: skip to the end of the sequence.
                    let kind = bytes[i + 1];
                    i += 2;
                    match kind {
                        b'[' | b'O' => {
                            while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                                i += 1;
                            }
                            i += 1;
                        }
                        b']' | b'_' | b'P' => {
                            while i < bytes.len() && bytes[i] != 0x07 && !(bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\')) {
                                i += 1;
                            }
                            i += if bytes.get(i) == Some(&0x07) { 1 } else { 2 };
                        }
                        _ => {}
                    }
                    keys.push(Key::Other);
                }
            }
            b'\r' | b'\n' => {
                keys.push(Key::Enter);
                i += 1;
            }
            0x7f | 0x08 => {
                keys.push(Key::Backspace);
                i += 1;
            }
            0x03 => {
                keys.push(Key::CtrlC);
                i += 1;
            }
            0x15 => {
                keys.push(Key::CtrlU);
                i += 1;
            }
            b if b < 0x20 => {
                keys.push(Key::Other);
                i += 1;
            }
            _ => {
                let len = match b {
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf7 => 4,
                    _ => 1,
                };
                let end = (i + len).min(bytes.len());
                match std::str::from_utf8(&bytes[i..end]).ok().and_then(|s| s.chars().next()) {
                    Some(c) => keys.push(Key::Char(c)),
                    None => keys.push(Key::Other),
                }
                i = end;
            }
        }
    }
    keys
}

/// Transmit and place a PNG with the kitty graphics protocol at the cursor,
/// scaled into `cols`×`rows` cells, without moving the cursor.
pub fn kitty_place(out: &mut Vec<u8>, id: u32, png: &[u8], cols: u16, rows: u16) {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    let bytes = data.as_bytes();
    let mut chunks = bytes.chunks(4096).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            let _ = write!(out, "\x1b_Ga=T,f=100,t=d,i={id},p=1,c={cols},r={rows},C=1,q=2,m={more};");
            first = false;
        } else {
            let _ = write!(out, "\x1b_Gm={more};");
        }
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\x1b\\");
    }
}

pub fn kitty_delete(out: &mut Vec<u8>, id: u32) {
    let _ = write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\");
}

pub fn kitty_delete_all(out: &mut Vec<u8>) {
    out.extend_from_slice(b"\x1b_Ga=d,d=A,q=2\x1b\\");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_probe_replies() {
        let reply = b"\x1b]10;rgb:e6e6/e6e6/eaea\x1b\\\x1b]11;rgb:16/16/1c\x07\x1b_Gi=31;OK\x1b\\\x1b[6;16;8t\x1b[?62;22c";
        let c = parse_caps(reply);
        assert!(c.graphics);
        assert_eq!(c.cell, Some((8, 16)));
        let bg = c.bg.unwrap();
        assert!((bg.0 - 0x16 as f32 / 255.0).abs() < 1e-3);
        assert!(c.fg.unwrap().luma() > 0.8);
        assert!(find_da1(reply));
    }

    #[test]
    fn no_graphics_without_ok() {
        let c = parse_caps(b"\x1b[?62;22c");
        assert!(!c.graphics && c.fg.is_none() && c.cell.is_none());
    }

    #[test]
    fn decodes_keys_and_skips_sequences() {
        let k = decode_keys(b" s\x1b[A\rq\x7f\x03\xc3\xa9");
        assert_eq!(
            k,
            vec![Key::Char(' '), Key::Char('s'), Key::Other, Key::Enter, Key::Char('q'), Key::Backspace, Key::CtrlC, Key::Char('é')]
        );
        assert_eq!(decode_keys(b"\x1b"), vec![Key::Esc]);
    }
}

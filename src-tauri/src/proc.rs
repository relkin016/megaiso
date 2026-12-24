//! Запуск зовнішніх процесів: з повним захопленням виводу або з построковим
//! стримінгом (для прогресу) та підтримкою скасування.

use crate::error::{AppError, AppResult};
use std::ffi::OsStr;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    // Імена файлів передаються як UTF-8 незалежно від локалі сесії (інакше xorriso/7z/genisoimage
    // у локалі C перетворюють кирилицю та інші не-ASCII символи на «?» або _).
    #[cfg(unix)]
    {
        c.env("LC_ALL", "C.UTF-8");
        c.env("LANG", "C.UTF-8");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

#[derive(Debug, Clone)]
pub struct ProcOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl ProcOutput {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
    /// Короткий текст помилки з stderr (останні рядки).
    pub fn error_tail(&self) -> String {
        let src = if self.stderr.trim().is_empty() { &self.stdout } else { &self.stderr };
        let lines: Vec<&str> = src.lines().filter(|l| !l.trim().is_empty()).collect();
        let start = lines.len().saturating_sub(6);
        lines[start..].join("\n")
    }
}

pub fn run_capture(cmd: &mut Command) -> AppResult<ProcOutput> {
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| AppError::new(format!("Не вдалося запустити {:?}: {e}", cmd.get_program())))?;
    Ok(ProcOutput {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Out,
    Err,
}

/// Розбиває потік на «рядки» за \n, \r і \x08 — так виводять прогрес 7z та xorriso.
fn pump(mut r: impl Read, stream: Stream, tx: mpsc::Sender<(Stream, String)>) {
    let mut buf = [0u8; 8192];
    let mut line: Vec<u8> = Vec::new();
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                for &b in &buf[..n] {
                    if b == b'\n' || b == b'\r' || b == 0x08 {
                        if !line.is_empty() {
                            let s = String::from_utf8_lossy(&line).into_owned();
                            line.clear();
                            if tx.send((stream, s)).is_err() {
                                return;
                            }
                        }
                    } else {
                        line.push(b);
                    }
                }
            }
        }
    }
    if !line.is_empty() {
        let _ = tx.send((stream, String::from_utf8_lossy(&line).into_owned()));
    }
}

/// Запускає процес, викликаючи `on_line` для кожного рядка stdout/stderr.
/// При встановленому `cancel` процес завершується і повертається помилка «скасовано».
pub fn run_streaming(
    mut cmd: Command,
    cancel: &AtomicBool,
    mut on_line: impl FnMut(Stream, &str),
) -> AppResult<ProcOutput> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| AppError::new(format!("Не вдалося запустити {program}: {e}")))?;
    let (tx, rx) = mpsc::channel();
    let out = child.stdout.take().expect("stdout piped");
    let err = child.stderr.take().expect("stderr piped");
    let tx2 = tx.clone();
    let t1 = std::thread::spawn(move || pump(out, Stream::Out, tx));
    let t2 = std::thread::spawn(move || pump(err, Stream::Err, tx2));
    let mut stdout = String::new();
    let mut stderr = String::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(AppError::cancelled());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok((s, line)) => {
                let dst = if s == Stream::Out { &mut stdout } else { &mut stderr };
                // Обмежуємо обсяг збереженого виводу.
                if dst.len() < 4 * 1024 * 1024 {
                    dst.push_str(&line);
                    dst.push('\n');
                }
                on_line(s, &line);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = t1.join();
    let _ = t2.join();
    let status = child.wait()?;
    Ok(ProcOutput { code: status.code().unwrap_or(-1), stdout, stderr })
}

/// Витягує відсоток з рядка на кшталт «  45%» або «xorriso : UPDATE :  12.34% done».
pub fn parse_percent(line: &str) -> Option<f64> {
    let idx = line.find('%')?;
    let head = &line[..idx];
    let start = head
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_digit() || *c == '.')
        .last()
        .map(|(i, _)| i)?;
    let v: f64 = head[start..].parse().ok()?;
    if (0.0..=100.0).contains(&v) {
        Some(v / 100.0)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_parsing() {
        assert_eq!(parse_percent("xorriso : UPDATE :  12.50% done"), Some(0.125));
        assert_eq!(parse_percent(" 45% 12 - file.txt"), Some(0.45));
        assert_eq!(parse_percent("no percent here"), None);
        assert_eq!(parse_percent("%"), None);
        assert_eq!(parse_percent("250%"), None);
    }
}

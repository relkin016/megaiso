//! Привілейований помічник. Головний процес запускає той самий бінарник з прапорцем
//! `--isoforge-helper <hex(JSON)>` через pkexec (Linux) або напряму, якщо вже має права.
//! Протокол: помічник пише JSON-рядки у stdout; рядок «cancel» у stdin скасовує операцію.

use crate::domain::plan::WriteRequest;
use crate::error::{AppError, AppResult};
use crate::tasks::TaskCtx;
use crate::tools::{self, Tool};
use crate::writer::{self, Reporter};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

pub const HELPER_FLAG: &str = "--isoforge-helper";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperJob {
    pub req: WriteRequest,
    pub confirm: String,
    pub expected_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum HelperMsg {
    Progress { fraction: Option<f64>, message: String },
    Log { level: String, message: String },
    Result { value: Value },
    Error { error: AppError },
}

struct StdoutReporter {
    out: Mutex<std::io::Stdout>,
}

impl StdoutReporter {
    fn send(&self, m: &HelperMsg) {
        if let Ok(s) = serde_json::to_string(m) {
            let mut o = self.out.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(o, "{s}");
            let _ = o.flush();
        }
    }
}

impl Reporter for StdoutReporter {
    fn progress(&self, fraction: Option<f64>, message: &str) {
        self.send(&HelperMsg::Progress { fraction, message: message.into() });
    }
    fn log(&self, level: &str, message: &str) {
        self.send(&HelperMsg::Log { level: level.into(), message: message.into() });
    }
}

/// Точка входу помічника (у привілейованому процесі).
pub fn run(args: &[String]) -> i32 {
    let rep = StdoutReporter { out: Mutex::new(std::io::stdout()) };
    let job: HelperJob = match args.first().and_then(|h| hex::decode(h).ok()).and_then(|b| serde_json::from_slice(&b).ok()) {
        Some(j) => j,
        None => {
            rep.send(&HelperMsg::Error { error: AppError::new("Помічник: некоректні аргументи") });
            return 2;
        }
    };
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                match line {
                    Ok(l) if l.trim() == "cancel" => cancel.store(true, Ordering::Relaxed),
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });
    }
    match writer::execute(&job.req, &job.confirm, job.expected_size, &rep, &cancel) {
        Ok(value) => {
            rep.send(&HelperMsg::Result { value });
            0
        }
        Err(error) => {
            rep.send(&HelperMsg::Error { error });
            1
        }
    }
}

struct CtxReporter<'a>(&'a TaskCtx);
impl Reporter for CtxReporter<'_> {
    fn progress(&self, fraction: Option<f64>, message: &str) {
        self.0.progress(fraction, message);
    }
    fn log(&self, level: &str, message: &str) {
        self.0.log(level, message);
    }
}

/// Виконує запис: напряму (якщо вже є права) або через pkexec у окремому процесі.
pub fn run_privileged(ctx: &TaskCtx, job: HelperJob) -> AppResult<Value> {
    if tools::is_privileged() && !cfg!(target_os = "linux") {
        // Windows з правами адміністратора: виконуємо в цьому ж процесі.
        return writer::execute(&job.req, &job.confirm, job.expected_size, &CtxReporter(ctx), &ctx.cancel);
    }
    // AppImage монтується через FUSE без доступу для root — запускаємо сам файл AppImage.
    let exe = std::env::var_os("APPIMAGE")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .ok_or_else(|| AppError::new("Не вдалося визначити шлях до виконуваного файлу"))?;
    let payload = hex::encode(serde_json::to_vec(&job).map_err(|e| AppError::new(e.to_string()))?);
    let mut cmd = if tools::is_privileged() {
        let mut c = crate::proc::command(&exe);
        c.arg(HELPER_FLAG).arg(&payload);
        c
    } else {
        let pk = tools::require(Tool::Pkexec)?;
        let mut c = crate::proc::command(pk);
        c.arg(&exe).arg(HELPER_FLAG).arg(&payload);
        c
    };
    ctx.log("info", "Запуск привілейованого помічника (може знадобитися пароль)");
    ctx.progress(None, "Очікування підтвердження прав адміністратора…");
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| AppError::new(format!("Не вдалося запустити помічника: {e}")))?;
    let mut stdin = child.stdin.take();
    let (tx, rx) = mpsc::channel::<Result<HelperMsg, String>>();
    let out = child.stdout.take().expect("stdout");
    let err = child.stderr.take().expect("stderr");
    let tx2 = tx.clone();
    let t1 = std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            let msg = serde_json::from_str::<HelperMsg>(&line).map_err(|_| line);
            if tx.send(msg).is_err() {
                break;
            }
        }
    });
    let t2 = std::thread::spawn(move || {
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            if tx2.send(Err(line)).is_err() {
                break;
            }
        }
    });
    let mut result: Option<Value> = None;
    let mut error: Option<AppError> = None;
    let mut cancel_sent = false;
    let mut stderr_tail: Vec<String> = Vec::new();
    loop {
        if ctx.cancelled() && !cancel_sent {
            cancel_sent = true;
            if let Some(s) = stdin.as_mut() {
                let _ = writeln!(s, "cancel");
                let _ = s.flush();
            }
            ctx.log("warn", "Надіслано запит на скасування — очікування безпечної зупинки");
        }
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(Ok(HelperMsg::Progress { fraction, message })) => ctx.progress(fraction, message),
            Ok(Ok(HelperMsg::Log { level, message })) => ctx.log(&level, message),
            Ok(Ok(HelperMsg::Result { value })) => result = Some(value),
            Ok(Ok(HelperMsg::Error { error: e })) => error = Some(e),
            Ok(Err(line)) => {
                if !line.trim().is_empty() {
                    ctx.log("warn", format!("помічник: {line}"));
                    stderr_tail.push(line);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = t1.join();
    let _ = t2.join();
    drop(stdin);
    let status = child.wait()?;
    if let Some(v) = result {
        return Ok(v);
    }
    if let Some(e) = error {
        return Err(e);
    }
    let code = status.code().unwrap_or(-1);
    if code == 126 || code == 127 {
        return Err(AppError::with_hint(
            "Автентифікацію скасовано або відхилено",
            "Для запису на пристрій потрібен пароль адміністратора (pkexec)",
        ));
    }
    if ctx.cancelled() {
        return Err(AppError::cancelled());
    }
    Err(AppError::new(format!(
        "Помічник завершився без результату (код {code}){}",
        if stderr_tail.is_empty() { String::new() } else { format!(": {}", stderr_tail.join(" ")) }
    )))
}

//! Менеджер фонових задач: черга, прогрес, лог і скасування.
//! Події у frontend: `task-update` (TaskInfo) та `log` (LogLine).

use crate::error::{lock, AppError, AppResult};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskInfo {
    pub id: u64,
    pub kind: String,
    pub title: String,
    pub state: TaskState,
    pub progress: Option<f64>,
    pub message: String,
    pub result: Option<Value>,
    pub error: Option<AppError>,
    pub created_at: u64,
    pub finished_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    pub ts: u64,
    pub level: String,
    pub task_id: Option<u64>,
    pub message: String,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

struct Entry {
    info: TaskInfo,
    cancel: Arc<AtomicBool>,
}

pub struct TaskManager {
    next: AtomicU64,
    tasks: Mutex<BTreeMap<u64, Entry>>,
    /// «Важкі» задачі (збірка, запис, розпакування) виконуються по одній.
    heavy_lane: Mutex<()>,
    logs: Mutex<Vec<LogLine>>,
}

pub struct TaskCtx {
    pub id: u64,
    app: AppHandle,
    mgr: Arc<TaskManager>,
    pub cancel: Arc<AtomicBool>,
    last_emit: Mutex<Instant>,
}

impl TaskCtx {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn check_cancel(&self) -> AppResult<()> {
        if self.cancelled() {
            Err(AppError::cancelled())
        } else {
            Ok(())
        }
    }

    /// Оновлює прогрес (0..1) і повідомлення; надсилає подію не частіше ніж раз на 120 мс.
    pub fn progress(&self, fraction: Option<f64>, message: impl Into<String>) {
        let message = message.into();
        let emit = {
            let mut last = lock(&self.last_emit);
            if last.elapsed().as_millis() >= 120 {
                *last = Instant::now();
                true
            } else {
                false
            }
        };
        let info = self.mgr.update(self.id, |t| {
            t.progress = fraction.map(|f| f.clamp(0.0, 1.0));
            t.message = message;
        });
        if emit {
            if let Some(i) = info {
                let _ = self.app.emit("task-update", i);
            }
        }
    }

    pub fn log(&self, level: &str, message: impl Into<String>) {
        self.mgr.log(&self.app, level, Some(self.id), message.into());
    }
}

/// Контекст фонової задачі, від якого залежать задачі (збірка, WIM, хеші…): прогрес, лог, скасування.
/// Окремий трейт дозволяє запускати ті самі задачі без Tauri — у тестах і CLI.
pub trait JobCtx: Sync {
    fn id(&self) -> u64;
    fn cancel_flag(&self) -> &AtomicBool;
    fn progress(&self, fraction: Option<f64>, message: String);
    fn log(&self, level: &str, message: String);
    fn cancelled(&self) -> bool {
        self.cancel_flag().load(Ordering::Relaxed)
    }
    fn check_cancel(&self) -> AppResult<()> {
        if self.cancelled() {
            Err(AppError::cancelled())
        } else {
            Ok(())
        }
    }
}

impl JobCtx for TaskCtx {
    fn id(&self) -> u64 {
        self.id
    }
    fn cancel_flag(&self) -> &AtomicBool {
        &self.cancel
    }
    fn progress(&self, fraction: Option<f64>, message: String) {
        TaskCtx::progress(self, fraction, message)
    }
    fn log(&self, level: &str, message: String) {
        TaskCtx::log(self, level, message)
    }
}

/// Простий контекст без UI: збирає лог у пам'ять (тести, консольний режим).
#[derive(Default)]
pub struct PlainCtx {
    pub cancel: AtomicBool,
    pub lines: Mutex<Vec<(String, String)>>,
    pub echo: bool,
}

impl JobCtx for PlainCtx {
    fn id(&self) -> u64 {
        0
    }
    fn cancel_flag(&self) -> &AtomicBool {
        &self.cancel
    }
    fn progress(&self, _fraction: Option<f64>, _message: String) {}
    fn log(&self, level: &str, message: String) {
        if self.echo {
            eprintln!("[{level}] {message}");
        }
        lock(&self.lines).push((level.to_string(), message));
    }
}

impl TaskManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            next: AtomicU64::new(1),
            tasks: Mutex::new(BTreeMap::new()),
            heavy_lane: Mutex::new(()),
            logs: Mutex::new(Vec::new()),
        })
    }

    fn update(&self, id: u64, f: impl FnOnce(&mut TaskInfo)) -> Option<TaskInfo> {
        let mut t = lock(&self.tasks);
        let e = t.get_mut(&id)?;
        f(&mut e.info);
        Some(e.info.clone())
    }

    pub fn log(&self, app: &AppHandle, level: &str, task_id: Option<u64>, message: String) {
        let line = LogLine { ts: now_ms(), level: level.into(), task_id, message };
        eprintln!("[{}] {}", line.level, line.message);
        {
            let mut l = lock(&self.logs);
            l.push(line.clone());
            let len = l.len();
            if len > 5000 {
                l.drain(..len - 5000);
            }
        }
        let _ = app.emit("log", line);
    }

    pub fn list(&self) -> Vec<TaskInfo> {
        lock(&self.tasks).values().map(|e| e.info.clone()).collect()
    }

    pub fn logs(&self) -> Vec<LogLine> {
        lock(&self.logs).clone()
    }

    pub fn cancel(&self, id: u64) -> bool {
        match lock(&self.tasks).get(&id) {
            Some(e) => {
                e.cancel.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    pub fn clear_finished(&self) {
        lock(&self.tasks).retain(|_, e| matches!(e.info.state, TaskState::Queued | TaskState::Running));
    }

    /// Запускає задачу у фоновому потоці й повертає її id.
    pub fn spawn<F>(self: &Arc<Self>, app: &AppHandle, kind: &str, title: String, heavy: bool, f: F) -> u64
    where
        F: FnOnce(&TaskCtx) -> AppResult<Value> + Send + 'static,
    {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let info = TaskInfo {
            id,
            kind: kind.into(),
            title,
            state: TaskState::Queued,
            progress: None,
            message: if heavy { "У черзі".into() } else { String::new() },
            result: None,
            error: None,
            created_at: now_ms(),
            finished_at: None,
        };
        lock(&self.tasks).insert(id, Entry { info: info.clone(), cancel: cancel.clone() });
        let _ = app.emit("task-update", info.clone());
        self.log(app, "info", Some(id), format!("Задачу додано: {}", info.title));

        let mgr = self.clone();
        let app = app.clone();
        std::thread::spawn(move || {
            let _lane = if heavy { Some(lock(&mgr.heavy_lane)) } else { None };
            let ctx = TaskCtx { id, app: app.clone(), mgr: mgr.clone(), cancel, last_emit: Mutex::new(Instant::now()) };
            let res = if ctx.cancelled() {
                Err(AppError::cancelled())
            } else {
                if let Some(i) = mgr.update(id, |t| {
                    t.state = TaskState::Running;
                    t.message = "Виконується".into();
                }) {
                    let _ = app.emit("task-update", i);
                }
                // Паніка в задачі не має валити застосунок.
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&ctx))) {
                    Ok(r) => r,
                    Err(p) => {
                        let msg = p
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                            .unwrap_or_else(|| "невідома паніка".into());
                        Err(AppError::new(format!("Внутрішня помилка: {msg}")))
                    }
                }
            };
            let info = mgr.update(id, |t| {
                t.finished_at = Some(now_ms());
                match res {
                    Ok(v) => {
                        t.state = TaskState::Done;
                        t.progress = Some(1.0);
                        t.message = "Готово".into();
                        t.result = Some(v);
                    }
                    Err(e) if e.is_cancelled() || ctx.cancelled() => {
                        t.state = TaskState::Cancelled;
                        t.message = "Скасовано".into();
                    }
                    Err(e) => {
                        t.state = TaskState::Failed;
                        t.message = e.message.clone();
                        t.error = Some(e);
                    }
                }
            });
            if let Some(i) = info {
                let level = match i.state {
                    TaskState::Done => "success",
                    TaskState::Cancelled => "warn",
                    _ => "error",
                };
                let msg = match &i.error {
                    Some(e) => format!("{}: {}", i.title, e),
                    None => format!("{}: {}", i.title, i.message),
                };
                mgr.log(&app, level, Some(id), msg);
                let _ = app.emit("task-update", i);
            }
        });
        id
    }
}

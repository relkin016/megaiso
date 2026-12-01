use serde::{Deserialize, Serialize};
use std::fmt;

/// Помилка, яку бачить користувач: зрозуміле повідомлення + (опційно) підказка, що робити.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppError {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub hint: Option<String>,
}

impl AppError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), hint: None }
    }

    pub fn with_hint(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self { message: message.into(), hint: Some(hint.into()) }
    }

    pub fn cancelled() -> Self {
        Self::new("Операцію скасовано")
    }

    pub fn is_cancelled(&self) -> bool {
        self.message == "Операцію скасовано"
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.hint {
            Some(h) => write!(f, "{} ({})", self.message, h),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for AppError {}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        let hint = match e.kind() {
            std::io::ErrorKind::PermissionDenied => Some("Недостатньо прав доступу до файлу або пристрою".to_string()),
            std::io::ErrorKind::NotFound => Some("Перевірте, що шлях існує".to_string()),
            _ => None,
        };
        Self { message: format!("Помилка вводу-виводу: {e}"), hint }
    }
}

impl From<String> for AppError {
    fn from(s: String) -> Self {
        Self::new(s)
    }
}

impl From<&str> for AppError {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

pub type AppResult<T> = Result<T, AppError>;

/// Блокування м'ютекса без паніки на «отруєному» стані.
pub fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

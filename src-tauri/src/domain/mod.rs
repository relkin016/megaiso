//! Доменна логіка без залежності від Tauri: читання ISO, сесія редагування,
//! хеші, порівняння, модель пристроїв, захисні правила, GRUB і dry-run планування.

pub mod compare;
pub mod devices;
pub mod grub;
pub mod guard;
pub mod hashing;
pub mod iso9660;
pub mod plan;
pub mod session;

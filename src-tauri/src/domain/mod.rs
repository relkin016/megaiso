//! Доменна логіка без залежності від Tauri: читання ISO, сесія редагування,
//! читання UDF, хеші, порівняння, модель пристроїв, захисні правила, GRUB і dry-run планування.

pub mod bootspec;
pub mod compare;
pub mod devices;
pub mod grub;
pub mod guard;
pub mod hashing;
pub mod iso9660;
pub mod plan;
pub mod session;
pub mod udf;

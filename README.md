# MegaISO

Кросплатформний (Linux + Windows, x64 та ARM64) двопанельний редактор ISO-образів на **Tauri 2 + Rust + React + Tailwind**.

## Можливості (0.2.x)

| Область | Що вміє |
|---|---|
| Інтерфейс | Дві панелі (локальна ФС ↔ образ), розкладка поруч / одна над одною, світла/темна тема, drag-and-drop між панелями та з файлового менеджера, мультивибір (Ctrl/Shift), контекстні меню, гарячі клавіші, черга задач і лог |
| Образи | Нативне читання ISO 9660 + Joliet + Rock Ridge (NM/CE/CL/RE, файли > 4 ГБ) і **UDF 1.02–2.60** (образи Windows, DVD/BD, mkudffs; metadata-розділи, inline/розріджені файли); IMG, ZIP, 7z — через 7-Zip |
| Unicode | Імена у UTF-8 на всіх етапах: Rock Ridge, Joliet (xorriso — UTF-16, 103 символи), UDF (CS0/UTF-16); утиліти запускаються з `C.UTF-8`; FAT/exFAT монтуються з `utf8` |
| Редагування | Додавання файлів/папок, нова папка, перейменування, видалення/відновлення, заміна файлів; статуси «додано / видалено / змінено» |
| Збірка | **ISO 9660 + RR + Joliet** через `xorriso` (побайтне відтворення завантаження: `-boot_image any replay`) або **ISO 9660 + Joliet + UDF** через `genisoimage` / `mkisofs` / `oscdimg` (інсталятори Windows, файли > 4 ГБ; El Torito BIOS + UEFI — за вмістом або за каталогом вихідного образу, опційно `efisys_noprompt.bin`). Автовибір формату; dry-run: місце, права, утиліта, завантажувач, мітка тому. **Після збірки — SHA-256** (у вікні, у задачі та файлом `.sha256` поруч) |
| WIM / ESD | Через `wimlib-imagex`: WIM ↔ ESD (LZMS solid / LZX / XPRESS), видалення редакцій, **об'єднання редакцій з кількох файлів** (напр. x86 + x64 в один install.esd) з автоматично унікальними іменами, перейменування й порядок індексів; редагування install.wim/esd прямо з образу з заміною (install.wim → install.esd) |
| Перевірка | SHA-256 / MD5 за один прохід, автопошук очікуваного хешу у `*.sha256`, `SHA256SUMS`, `MD5SUMS`; порівняння двох образів (за розміром або вмістом), експорт звіту |
| Запис | Весь диск (USB) · розділ побайтово (Raw) · розділ «розпакувати + GRUB2» (FAT32 / exFAT / NTFS, пункти `linux/initrd`, `loopback` та UEFI `chainloader`) |
| Безпека | Блокування `/`, `/boot`, `/boot/efi`, `/home`, swap, ESP, Recovery, MSR, `C:\` і дисків з ними (включно з LUKS/LVM усередині); dry-run; підтвердження введенням імені пристрою; повторна перевірка у привілейованому процесі; перевірка запису читанням |

Якщо зовнішньої утиліти немає (`xorriso`, `genisoimage`, `wimlib-imagex`, `7z`, `mkfs.*`, `pkexec`), дія не імітується — повертається помилка з командою встановлення для вашого дистрибутива (див. «Утиліти» на панелі інструментів).

## Структура

```
src-tauri/src/
  domain/            чиста логіка без Tauri (покрита тестами)
    iso9660.rs       читач ISO 9660 / Joliet / Rock Ridge, каталог El Torito
    udf.rs           читач UDF (ECMA-167 / OSTA UDF)
    bootspec.rs      завантажувальні записи для збірки з каталогу (Windows, ISOLINUX, GRUB, каталог)
    session.rs       віртуальне дерево сесії → операції xorriso
    hashing.rs       SHA-256/MD5, розбір SHA256SUMS
    compare.rs       diff двох образів
    devices.rs       модель дисків, розбір lsblk / PowerShell
    guard.rs         захисні правила для системних дисків і розділів
    grub.rs          розпізнавання дистрибутива, генерація меню GRUB2
    plan.rs          dry-run збірки та запису
  image.rs           відкриття образів (нативно або 7-Zip), розпакування
  jobs.rs            фонові задачі: збірка (xorriso / genisoimage / oscdimg) + SHA-256, витягування, хеші, порівняння
  wim.rs             WIM / ESD: перегляд, конвертація, видалення та об'єднання редакцій (wimlib)
  writer.rs          запис на пристрої (raw, extract & boot)
  helper.rs          привілейований помічник (pkexec), протокол JSON-рядків
  tasks.rs           черга задач, прогрес, лог (події task-update / log)
  commands.rs        Tauri-команди
  tests/xorriso_e2e.rs  наскрізний тест зі справжнім xorriso
  tests/udf_e2e.rs      UDF: genisoimage → нативний читач → редагування → перезбірка, Unicode, SHA-256
  tests/wim_e2e.rs      WIM → ESD, видалення та об'єднання редакцій зі справжнім wimlib
  tests/real_images.rs  перевірка на справжніх образах (вмикається змінними середовища, див. файл)
src/                 React + Tailwind: панелі, діалоги, стан (zustand)
ci/                  збірка на віддаленій ноді, реліз, MEGA, сайт, Discord
site/                сторінка завантаження (release.json)
```

## Запис на пристрої та права

Запис виконує той самий бінарник у режимі помічника (`--megaiso-helper`), запущений через `pkexec` у Linux
(або напряму, якщо програма вже запущена від root/адміністратора). Помічник заново перелічує пристрої та
повторно виконує всі перевірки — підробити ціль з інтерфейсу неможливо. У Windows програму треба запустити
«від імені адміністратора».

## Збірка

Компіляція відбувається на сборочній ноді (або локально з `LOCAL=1`):

```
ci/remote_build.sh check     # tsc + vite + cargo test + clippy -D warnings
LOCAL=1 ci/remote_build.sh release   # те саме на цій машині
ci/remote_build.sh release   # + пакети deb / AppImage / rpm → release/ і ~/Downloads (з перевіркою SHA-256)
ci/release.sh "що нового"    # реліз: MEGA (2 версії) → site/release.json → коміт → Discord
ci/bump.sh                   # 0.x.Y → 0.x.Y+1 у tauri.conf.json, Cargo.toml, package.json
```

Облікові дані MEGA — змінні `MEGA_LOGIN` / `MEGA_PASSWORD` або файл `.mega` (у `.gitignore`).

## Пакети

| Файл | Платформа |
|---|---|
| `MegaISO-X.Y.Z-amd64.deb`, `-x86_64.rpm`, `-x86_64.AppImage` | Linux x64 |
| `MegaISO-X.Y.Z-arm64.deb`, `-aarch64.rpm` | Linux ARM64 (Raspberry Pi 4/5, Ampere, Snapdragon-ноутбуки з Linux) |
| `MegaISO-X.Y.Z-windows-x64.zip` | Windows 10/11 x64 |
| `MegaISO-X.Y.Z-windows-arm64.zip` | Windows 11 ARM64 (нативно, без емуляції) |

ARM64-збірка для Linux потребує на сборочній машині multiarch:
`dpkg --add-architecture arm64 && apt install gcc-aarch64-linux-gnu libwebkit2gtk-4.1-dev:arm64 libgtk-3-dev:arm64 libssl-dev:arm64`;
для Windows ARM64 — [llvm-mingw](https://github.com/mstorsjo/llvm-mingw) у `~/tools/llvm-mingw` і `rustup target add aarch64-pc-windows-gnullvm`.

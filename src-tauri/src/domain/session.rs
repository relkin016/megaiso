//! Робоча сесія редагування образу: віртуальне дерево поверх вихідного образу
//! (або порожнє для нового ISO) зі статусами «додано / видалено / змінено» та
//! перетворенням змін у послідовність команд xorriso.

use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub type NodeId = u64;
pub const ROOT: NodeId = 0;

#[derive(Debug, Clone, PartialEq)]
pub enum Origin {
    /// Елемент вихідного образу з оригінальним шляхом.
    Image { orig_path: String, orig_name: String },
    /// Файл/каталог з локальної ФС.
    Host { path: PathBuf },
    /// Новий порожній каталог.
    NewDir,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub origin: Origin,
    /// Файл образу замінено локальним файлом.
    pub replaced_by: Option<PathBuf>,
    /// Позначено на видалення (лише для елементів образу).
    pub deleted: bool,
    /// Для доданого каталогу: вміст не змінювався всередині сесії → можна відобразити одним `-map`.
    pub pristine: bool,
    pub children: Vec<NodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Original,
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeView {
    pub id: NodeId,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub child_count: usize,
    pub mtime: Option<i64>,
    pub status: Status,
    pub source: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirTreeNode {
    pub id: NodeId,
    pub name: String,
    pub status: Status,
    pub children: Vec<DirTreeNode>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum XOp {
    Rm(String),
    Mv(String, String),
    Mkdir(String),
    Map(PathBuf, String),
}

impl XOp {
    pub fn args(&self) -> Vec<std::ffi::OsString> {
        match self {
            XOp::Rm(p) => vec!["-rm_r".into(), p.into(), "--".into()],
            XOp::Mv(a, b) => vec!["-mv".into(), a.into(), b.into(), "--".into()],
            XOp::Mkdir(p) => vec!["-mkdir".into(), p.into(), "--".into()],
            XOp::Map(h, p) => vec!["-map".into(), h.into(), p.into()],
        }
    }

    pub fn describe(&self) -> String {
        match self {
            XOp::Rm(p) => format!("видалити {p}"),
            XOp::Mv(a, b) => format!("перейменувати {a} → {b}"),
            XOp::Mkdir(p) => format!("створити каталог {p}"),
            XOp::Map(h, p) => format!("додати {} → {p}", h.display()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChangeSummary {
    pub added_files: usize,
    pub added_dirs: usize,
    pub deleted: usize,
    pub renamed: usize,
    pub replaced: usize,
    pub live_files: usize,
    pub live_bytes: u64,
}

impl ChangeSummary {
    pub fn is_empty(&self) -> bool {
        self.added_files + self.added_dirs + self.deleted + self.renamed + self.replaced == 0
    }
}

/// Запис вихідного образу для побудови сесії.
#[derive(Debug, Clone)]
pub struct BaseEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct Session {
    nodes: HashMap<NodeId, Node>,
    next_id: NodeId,
    pub volume_id: String,
    pub has_base: bool,
}

const MAX_SCAN_DEPTH: usize = 256;

pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.trim().is_empty() {
        return Err("Ім'я не може бути порожнім".into());
    }
    if name == "." || name == ".." {
        return Err("Недопустиме ім'я".into());
    }
    if name.contains('/') || name.contains('\0') || name.contains('\\') {
        return Err("Ім'я не може містити / або \\".into());
    }
    if name.len() > 255 {
        return Err("Ім'я задовге (максимум 255 байт)".into());
    }
    Ok(())
}

impl Session {
    pub fn new_empty(volume_id: &str) -> Self {
        let mut nodes = HashMap::new();
        nodes.insert(ROOT, Self::root_node());
        Self { nodes, next_id: 1, volume_id: volume_id.to_string(), has_base: false }
    }

    fn root_node() -> Node {
        Node {
            id: ROOT,
            parent: None,
            name: String::new(),
            is_dir: true,
            size: 0,
            mtime: None,
            origin: Origin::Image { orig_path: "/".into(), orig_name: String::new() },
            replaced_by: None,
            deleted: false,
            pristine: false,
            children: Vec::new(),
        }
    }

    /// Будує сесію з відсортованого за шляхом списку записів образу.
    pub fn from_base(volume_id: &str, entries: &[BaseEntry]) -> Self {
        let mut s = Self::new_empty(volume_id);
        s.has_base = true;
        let mut by_path: HashMap<String, NodeId> = HashMap::new();
        by_path.insert(String::new(), ROOT);
        let mut sorted: Vec<&BaseEntry> = entries.iter().collect();
        sorted.sort_by(|a, b| a.path.cmp(&b.path));
        for e in sorted {
            let path = e.path.trim_end_matches('/');
            let (parent_path, name) = match path.rfind('/') {
                Some(i) => (&path[..i], &path[i + 1..]),
                None => continue,
            };
            let parent = match by_path.get(parent_path) {
                Some(&p) => p,
                None => continue,
            };
            let id = s.alloc(Node {
                id: 0,
                parent: Some(parent),
                name: name.to_string(),
                is_dir: e.is_dir,
                size: e.size,
                mtime: e.mtime,
                origin: Origin::Image { orig_path: path.to_string(), orig_name: name.to_string() },
                replaced_by: None,
                deleted: false,
                pristine: false,
                children: Vec::new(),
            });
            if e.is_dir {
                by_path.insert(path.to_string(), id);
            }
        }
        s
    }

    fn alloc(&mut self, mut node: Node) -> NodeId {
        let id = self.next_id;
        self.next_id += 1;
        node.id = id;
        if let Some(p) = node.parent {
            if let Some(pn) = self.nodes.get_mut(&p) {
                pn.children.push(id);
            }
        }
        self.nodes.insert(id, node);
        id
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    fn get(&self, id: NodeId) -> Result<&Node, String> {
        self.nodes.get(&id).ok_or_else(|| format!("Елемент #{id} не знайдено"))
    }

    pub fn status(&self, n: &Node) -> Status {
        if self.is_deleted(n.id) {
            return Status::Deleted;
        }
        match &n.origin {
            Origin::Host { .. } | Origin::NewDir => Status::Added,
            Origin::Image { orig_name, .. } => {
                if n.replaced_by.is_some() || (n.id != ROOT && *orig_name != n.name) {
                    Status::Modified
                } else {
                    Status::Original
                }
            }
        }
    }

    /// Видалений сам або хтось із предків.
    pub fn is_deleted(&self, id: NodeId) -> bool {
        let mut cur = Some(id);
        while let Some(c) = cur {
            match self.nodes.get(&c) {
                Some(n) if n.deleted => return true,
                Some(n) => cur = n.parent,
                None => return false,
            }
        }
        false
    }

    pub fn path_of(&self, id: NodeId) -> String {
        let mut parts = Vec::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            match self.nodes.get(&c) {
                Some(n) if n.id != ROOT => {
                    parts.push(n.name.clone());
                    cur = n.parent;
                }
                _ => break,
            }
        }
        parts.reverse();
        format!("/{}", parts.join("/"))
    }

    /// Ланцюжок предків від кореня до id (включно) для «хлібних крихт».
    pub fn breadcrumbs(&self, id: NodeId) -> Vec<(NodeId, String)> {
        let mut v = Vec::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            match self.nodes.get(&c) {
                Some(n) => {
                    v.push((n.id, if n.id == ROOT { "/".to_string() } else { n.name.clone() }));
                    cur = n.parent;
                }
                None => break,
            }
        }
        v.reverse();
        v
    }

    fn view(&self, n: &Node) -> NodeView {
        let source = match (&n.origin, &n.replaced_by) {
            (_, Some(r)) => Some(r.display().to_string()),
            (Origin::Host { path }, _) => Some(path.display().to_string()),
            _ => None,
        };
        NodeView {
            id: n.id,
            name: n.name.clone(),
            is_dir: n.is_dir,
            size: n.size,
            child_count: n.children.len(),
            mtime: n.mtime,
            status: self.status(n),
            source,
            path: self.path_of(n.id),
        }
    }

    pub fn list(&self, dir: NodeId) -> Result<Vec<NodeView>, String> {
        let d = self.get(dir)?;
        if !d.is_dir {
            return Err("Це не каталог".into());
        }
        let mut v: Vec<NodeView> = d.children.iter().filter_map(|c| self.nodes.get(c)).map(|n| self.view(n)).collect();
        v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(v)
    }

    pub fn dir_tree(&self) -> DirTreeNode {
        self.dir_tree_of(ROOT, 0)
    }

    fn dir_tree_of(&self, id: NodeId, depth: usize) -> DirTreeNode {
        let n = &self.nodes[&id];
        let mut children: Vec<DirTreeNode> = if depth < 64 {
            n.children
                .iter()
                .filter_map(|c| self.nodes.get(c))
                .filter(|c| c.is_dir)
                .map(|c| self.dir_tree_of(c.id, depth + 1))
                .collect()
        } else {
            Vec::new()
        };
        children.sort_by_key(|c| c.name.to_lowercase());
        DirTreeNode { id, name: if id == ROOT { "/".into() } else { n.name.clone() }, status: self.status(n), children }
    }

    fn child_by_name(&self, dir: NodeId, name: &str, include_deleted: bool) -> Option<NodeId> {
        self.nodes.get(&dir)?.children.iter().copied().find(|c| {
            self.nodes.get(c).is_some_and(|n| n.name == name && (include_deleted || !n.deleted))
        })
    }

    /// Позначає предків-«додані каталоги» як змінені (потрібен поелементний мапінг).
    fn taint(&mut self, id: NodeId) {
        let mut cur = Some(id);
        while let Some(c) = cur {
            match self.nodes.get_mut(&c) {
                Some(n) => {
                    n.pristine = false;
                    cur = n.parent;
                }
                None => break,
            }
        }
    }

    fn ensure_dir(&self, dir: NodeId) -> Result<(), String> {
        let d = self.get(dir)?;
        if !d.is_dir {
            return Err("Ціль не є каталогом".into());
        }
        if self.is_deleted(dir) {
            return Err("Каталог позначено на видалення — спершу відновіть його".into());
        }
        Ok(())
    }

    pub fn mkdir(&mut self, dir: NodeId, name: &str) -> Result<NodeId, String> {
        validate_name(name)?;
        self.ensure_dir(dir)?;
        if self.child_by_name(dir, name, false).is_some() {
            return Err(format!("«{name}» вже існує"));
        }
        self.taint(dir);
        Ok(self.alloc(Node {
            id: 0,
            parent: Some(dir),
            name: name.to_string(),
            is_dir: true,
            size: 0,
            mtime: None,
            origin: Origin::NewDir,
            replaced_by: None,
            deleted: false,
            pristine: false,
            children: Vec::new(),
        }))
    }

    /// Додає файли/каталоги з локальної ФС у каталог сесії. Повертає попередження.
    pub fn add_host_paths(&mut self, dir: NodeId, paths: &[PathBuf]) -> Result<Vec<String>, String> {
        self.ensure_dir(dir)?;
        let mut warnings = Vec::new();
        for p in paths {
            if let Err(e) = self.add_host(dir, p, 0, &mut warnings) {
                warnings.push(e);
            }
        }
        Ok(warnings)
    }

    fn add_host(&mut self, dir: NodeId, host: &Path, depth: usize, warnings: &mut Vec<String>) -> Result<(), String> {
        if depth > MAX_SCAN_DEPTH {
            return Err(format!("{}: завелика глибина вкладеності", host.display()));
        }
        let meta = std::fs::metadata(host).map_err(|e| format!("{}: {e}", host.display()))?;
        let name = host
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{}: не можна додати корінь файлової системи", host.display()))?;
        validate_name(&name)?;
        if !meta.is_dir() && !meta.is_file() {
            return Err(format!("{}: спеціальний файл пропущено", host.display()));
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);

        // Активний сусід з таким самим іменем.
        if let Some(existing) = self.child_by_name(dir, &name, false) {
            let ex = self.nodes[&existing].clone();
            match (ex.is_dir, meta.is_dir()) {
                (true, true) => {
                    // Злиття каталогів.
                    self.taint(existing);
                    for ent in std::fs::read_dir(host).map_err(|e| format!("{}: {e}", host.display()))? {
                        let ent = ent.map_err(|e| e.to_string())?;
                        if let Err(e) = self.add_host(existing, &ent.path(), depth + 1, warnings) {
                            warnings.push(e);
                        }
                    }
                    return Ok(());
                }
                (false, false) => {
                    self.taint(dir);
                    let n = self.nodes.get_mut(&existing).unwrap();
                    match &n.origin {
                        Origin::Image { .. } => n.replaced_by = Some(host.to_path_buf()),
                        _ => n.origin = Origin::Host { path: host.to_path_buf() },
                    }
                    n.size = meta.len();
                    n.mtime = mtime;
                    warnings.push(format!("«{name}» замінено новою версією"));
                    return Ok(());
                }
                _ => {
                    return Err(format!(
                        "Конфлікт: «{name}» вже існує як {}",
                        if ex.is_dir { "каталог" } else { "файл" }
                    ))
                }
            }
        }

        self.taint(dir);
        let id = self.alloc(Node {
            id: 0,
            parent: Some(dir),
            name,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            mtime,
            origin: Origin::Host { path: host.to_path_buf() },
            replaced_by: None,
            deleted: false,
            pristine: meta.is_dir(),
            children: Vec::new(),
        });
        if meta.is_dir() {
            let rd = std::fs::read_dir(host).map_err(|e| format!("{}: {e}", host.display()))?;
            let mut ents: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
            ents.sort();
            for p in ents {
                // Проходимо вміст напряму, не порушуючи pristine (це початковий вміст каталогу).
                if let Err(e) = self.add_host_initial(id, &p, depth + 1) {
                    warnings.push(e);
                    // Каталог неможливо відобразити цілком — пропущений елемент не має потрапити в образ.
                    self.taint(id);
                }
            }
        }
        Ok(())
    }

    fn add_host_initial(&mut self, dir: NodeId, host: &Path, depth: usize) -> Result<(), String> {
        if depth > MAX_SCAN_DEPTH {
            return Err(format!("{}: завелика глибина вкладеності", host.display()));
        }
        let meta = std::fs::metadata(host).map_err(|e| format!("{}: {e}", host.display()))?;
        if !meta.is_dir() && !meta.is_file() {
            return Err(format!("{}: спеціальний файл пропущено", host.display()));
        }
        let name = host.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        validate_name(&name)?;
        let id = self.alloc(Node {
            id: 0,
            parent: Some(dir),
            name,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            mtime: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64),
            origin: Origin::Host { path: host.to_path_buf() },
            replaced_by: None,
            deleted: false,
            pristine: meta.is_dir(),
            children: Vec::new(),
        });
        if meta.is_dir() {
            let mut ents: Vec<PathBuf> = std::fs::read_dir(host)
                .map_err(|e| format!("{}: {e}", host.display()))?
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .collect();
            ents.sort();
            for p in ents {
                self.add_host_initial(id, &p, depth + 1)?;
            }
        }
        Ok(())
    }

    pub fn rename(&mut self, id: NodeId, new_name: &str) -> Result<(), String> {
        validate_name(new_name)?;
        if id == ROOT {
            return Err("Корінь не можна перейменувати".into());
        }
        let n = self.get(id)?;
        if self.is_deleted(id) {
            return Err("Елемент позначено на видалення".into());
        }
        if n.name == new_name {
            return Ok(());
        }
        let parent = n.parent.unwrap_or(ROOT);
        if self.child_by_name(parent, new_name, false).is_some() {
            return Err(format!("«{new_name}» вже існує в цьому каталозі"));
        }
        self.taint(parent);
        self.nodes.get_mut(&id).unwrap().name = new_name.to_string();
        Ok(())
    }

    fn remove_subtree(&mut self, id: NodeId) {
        let mut stack = vec![id];
        while let Some(c) = stack.pop() {
            if let Some(n) = self.nodes.remove(&c) {
                stack.extend(n.children);
            }
        }
    }

    pub fn delete(&mut self, ids: &[NodeId]) -> Result<usize, String> {
        let mut count = 0;
        for &id in ids {
            if id == ROOT {
                return Err("Корінь не можна видалити".into());
            }
            let Some(n) = self.nodes.get(&id).cloned() else { continue };
            let parent = n.parent.unwrap_or(ROOT);
            match n.origin {
                Origin::Image { .. } => {
                    self.nodes.get_mut(&id).unwrap().deleted = true;
                }
                _ => {
                    if let Some(p) = self.nodes.get_mut(&parent) {
                        p.children.retain(|c| *c != id);
                    }
                    self.remove_subtree(id);
                }
            }
            self.taint(parent);
            count += 1;
        }
        Ok(count)
    }

    /// Замінює файл локальним файлом. Те саме ім'я — заміна вмісту; інше ім'я (install.wim → install.esd) —
    /// старий елемент видаляється, а новий додається в той самий каталог.
    pub fn replace_with_host(&mut self, id: NodeId, host: &Path) -> Result<(), String> {
        let n = self.get(id)?.clone();
        if n.is_dir {
            return Err("Замінити можна лише файл".into());
        }
        if self.is_deleted(id) {
            return Err("Елемент позначено на видалення".into());
        }
        let meta = std::fs::metadata(host).map_err(|e| format!("{}: {e}", host.display()))?;
        if !meta.is_file() {
            return Err(format!("{} не є файлом", host.display()));
        }
        let new_name = host.file_name().map(|x| x.to_string_lossy().into_owned()).ok_or("некоректне ім'я файлу")?;
        let parent = n.parent.unwrap_or(ROOT);
        let mut warnings = Vec::new();
        if new_name != n.name {
            if self.child_by_name(parent, &new_name, false).is_some() {
                return Err(format!("«{new_name}» вже існує в цьому каталозі"));
            }
            self.delete(&[id])?;
        }
        self.add_host(parent, host, 0, &mut warnings)
    }

    pub fn restore(&mut self, ids: &[NodeId]) -> Result<usize, String> {
        let mut count = 0;
        for &id in ids {
            // Відновлюємо елемент і видалених предків.
            let mut chain = Vec::new();
            let mut cur = Some(id);
            while let Some(c) = cur {
                let n = self.get(c)?;
                if n.deleted {
                    chain.push(c);
                }
                cur = n.parent;
            }
            for c in chain {
                let n = &self.nodes[&c];
                let parent = n.parent.unwrap_or(ROOT);
                let clash = self.nodes[&parent]
                    .children
                    .iter()
                    .any(|s| *s != c && self.nodes.get(s).is_some_and(|x| !x.deleted && x.name == n.name));
                if clash {
                    return Err(format!("Неможливо відновити «{}»: ім'я вже зайняте", n.name));
                }
                self.nodes.get_mut(&c).unwrap().deleted = false;
                count += 1;
            }
            // Скасування заміни файлу.
            if let Some(n) = self.nodes.get_mut(&id) {
                if n.replaced_by.take().is_some() {
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    pub fn summary(&self) -> ChangeSummary {
        let mut s = ChangeSummary::default();
        for n in self.nodes.values() {
            if n.id == ROOT {
                continue;
            }
            let deleted_self = n.deleted;
            let deleted = self.is_deleted(n.id);
            match &n.origin {
                Origin::Image { orig_name, .. } => {
                    if deleted_self && !n.parent.is_some_and(|p| self.is_deleted(p)) {
                        s.deleted += 1;
                    }
                    if !deleted && *orig_name != n.name {
                        s.renamed += 1;
                    }
                    if !deleted && n.replaced_by.is_some() {
                        s.replaced += 1;
                    }
                }
                Origin::Host { .. } | Origin::NewDir => {
                    if n.is_dir {
                        s.added_dirs += 1;
                    } else {
                        s.added_files += 1;
                    }
                }
            }
            if !deleted && !n.is_dir {
                s.live_files += 1;
                s.live_bytes += n.size;
            }
        }
        s
    }

    /// Сумарний розмір «живих» файлів у піддереві (для прогресу розпакування).
    pub fn subtree_size(&self, id: NodeId) -> u64 {
        let Some(n) = self.nodes.get(&id) else { return 0 };
        if n.deleted {
            return 0;
        }
        if !n.is_dir {
            return n.size;
        }
        n.children.iter().map(|c| self.subtree_size(*c)).sum()
    }

    /// Найбільший «живий» файл (для перевірки обмеження FAT32 тощо).
    pub fn largest_file(&self) -> u64 {
        self.nodes.values().filter(|n| !n.is_dir && !self.is_deleted(n.id)).map(|n| n.size).max().unwrap_or(0)
    }

    /// Локальні джерела, яких більше не існує.
    pub fn missing_sources(&self) -> Vec<String> {
        let mut v = Vec::new();
        for n in self.nodes.values() {
            if self.is_deleted(n.id) {
                continue;
            }
            let p = match (&n.origin, &n.replaced_by) {
                (_, Some(r)) => Some(r),
                (Origin::Host { path }, _) => Some(path),
                _ => None,
            };
            if let Some(p) = p {
                if !p.exists() {
                    v.push(p.display().to_string());
                }
            }
        }
        v.sort();
        v
    }

    fn sorted_children(&self, id: NodeId) -> Vec<NodeId> {
        let mut c = self.nodes[&id].children.clone();
        c.sort_by(|a, b| self.nodes[a].name.cmp(&self.nodes[b].name).then(a.cmp(b)));
        c
    }

    fn tmp_name(id: NodeId) -> String {
        format!(".megaiso-mv-{id}")
    }

    /// Перетворює зміни сесії на впорядкований список операцій xorriso.
    /// Порядок: видалення (за оригінальними шляхами) → перейменування у два етапи
    /// (через тимчасові імена, щоб обмін іменами не конфліктував) → створення каталогів і додавання.
    pub fn edit_ops(&self) -> Vec<XOp> {
        let mut ops = Vec::new();
        // 1. Видалення.
        let mut stack = vec![ROOT];
        while let Some(id) = stack.pop() {
            for c in self.sorted_children(id).into_iter().rev() {
                let n = &self.nodes[&c];
                if let Origin::Image { orig_path, .. } = &n.origin {
                    if n.deleted {
                        ops.push(XOp::Rm(orig_path.clone()));
                    } else if n.is_dir {
                        stack.push(c);
                    }
                }
            }
        }
        // 2a. Перейменування у тимчасові імена (від найглибших, шляхи ще оригінальні).
        let mut renamed: Vec<NodeId> = Vec::new();
        self.collect_renamed(ROOT, &mut renamed);
        for &id in renamed.iter().rev() {
            if let Origin::Image { orig_path, .. } = &self.nodes[&id].origin {
                let parent = match orig_path.rfind('/') {
                    Some(0) => "".to_string(),
                    Some(i) => orig_path[..i].to_string(),
                    None => continue,
                };
                ops.push(XOp::Mv(orig_path.clone(), format!("{parent}/{}", Self::tmp_name(id))));
            }
        }
        // 2b. З тимчасових у кінцеві (згори вниз, батьки вже на місці).
        for &id in &renamed {
            let n = &self.nodes[&id];
            let parent_cur = self.path_of(n.parent.unwrap_or(ROOT));
            let parent_cur = if parent_cur == "/" { String::new() } else { parent_cur };
            ops.push(XOp::Mv(format!("{parent_cur}/{}", Self::tmp_name(id)), format!("{parent_cur}/{}", n.name)));
        }
        // 3. Нові каталоги та файли.
        self.collect_adds(ROOT, &mut ops);
        ops
    }

    fn collect_renamed(&self, id: NodeId, out: &mut Vec<NodeId>) {
        for c in self.sorted_children(id) {
            let n = &self.nodes[&c];
            if n.deleted {
                continue;
            }
            if let Origin::Image { orig_name, .. } = &n.origin {
                if *orig_name != n.name {
                    out.push(c);
                }
                if n.is_dir {
                    self.collect_renamed(c, out);
                }
            }
        }
    }

    fn collect_adds(&self, id: NodeId, ops: &mut Vec<XOp>) {
        for c in self.sorted_children(id) {
            let n = &self.nodes[&c];
            if n.deleted {
                continue;
            }
            let path = self.path_of(c);
            match &n.origin {
                Origin::NewDir => {
                    ops.push(XOp::Mkdir(path));
                    self.collect_adds(c, ops);
                }
                Origin::Host { path: host } => {
                    if n.is_dir && !n.pristine {
                        ops.push(XOp::Mkdir(path));
                        self.collect_adds(c, ops);
                    } else {
                        ops.push(XOp::Map(host.clone(), path));
                    }
                }
                Origin::Image { .. } => {
                    if let Some(r) = &n.replaced_by {
                        ops.push(XOp::Map(r.clone(), path));
                    } else if n.is_dir {
                        self.collect_adds(c, ops);
                    }
                }
            }
        }
    }

    /// Джерело для розпакування елемента сесії.
    pub fn extract_source(&self, id: NodeId) -> Result<ExtractSource, String> {
        let n = self.get(id)?;
        if let Some(r) = &n.replaced_by {
            return Ok(ExtractSource::Host(r.clone()));
        }
        match &n.origin {
            Origin::Host { path } if n.pristine || !n.is_dir => Ok(ExtractSource::Host(path.clone())),
            Origin::Image { orig_path, .. } if !self.subtree_modified(id) => Ok(ExtractSource::Image(orig_path.clone())),
            _ => Ok(ExtractSource::Mixed(self.flatten(id))),
        }
    }

    fn subtree_modified(&self, id: NodeId) -> bool {
        let n = &self.nodes[&id];
        if self.status(n) != Status::Original {
            return true;
        }
        n.children.iter().any(|c| self.subtree_modified(*c))
    }

    /// Поелементний план для змішаних каталогів: (відносний шлях, джерело або None для каталогу).
    fn flatten(&self, id: NodeId) -> Vec<(String, Option<ExtractSource>)> {
        let mut out = vec![(String::new(), None)];
        self.flatten_into(id, "", &mut out);
        out
    }

    fn flatten_into(&self, id: NodeId, rel: &str, out: &mut Vec<(String, Option<ExtractSource>)>) {
        for c in self.sorted_children(id) {
            let n = &self.nodes[&c];
            if n.deleted {
                continue;
            }
            let r = if rel.is_empty() { n.name.clone() } else { format!("{rel}/{}", n.name) };
            if n.is_dir {
                out.push((r.clone(), None));
                self.flatten_into(c, &r, out);
            } else {
                let src = match (&n.replaced_by, &n.origin) {
                    (Some(h), _) => ExtractSource::Host(h.clone()),
                    (None, Origin::Host { path }) => ExtractSource::Host(path.clone()),
                    (None, Origin::Image { orig_path, .. }) => ExtractSource::Image(orig_path.clone()),
                    (None, Origin::NewDir) => continue,
                };
                out.push((r, Some(src)));
            }
        }
    }

    /// Плоский список «живих» шляхів з розмірами (для порівняння/діагностики).
    pub fn live_paths(&self) -> BTreeMap<String, (bool, u64)> {
        let mut m = BTreeMap::new();
        for n in self.nodes.values() {
            if n.id != ROOT && !self.is_deleted(n.id) {
                m.insert(self.path_of(n.id), (n.is_dir, n.size));
            }
        }
        m
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExtractSource {
    Image(String),
    Host(PathBuf),
    Mixed(Vec<(String, Option<ExtractSource>)>),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Session {
        let e = |p: &str, d: bool, s: u64| BaseEntry { path: p.into(), is_dir: d, size: s, mtime: None };
        Session::from_base(
            "VOL",
            &[
                e("/boot", true, 0),
                e("/boot/grub", true, 0),
                e("/boot/grub/grub.cfg", false, 10),
                e("/casper", true, 0),
                e("/casper/vmlinuz", false, 100),
                e("/a", false, 1),
                e("/b", false, 2),
                e("/README", false, 5),
            ],
        )
    }

    fn id_of(s: &Session, path: &str) -> NodeId {
        s.nodes.values().find(|n| s.path_of(n.id) == path).map(|n| n.id).unwrap()
    }

    #[test]
    fn builds_tree_from_base() {
        let s = base();
        let root = s.list(ROOT).unwrap();
        let names: Vec<_> = root.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, vec!["boot", "casper", "a", "b", "README"]);
        assert!(root.iter().all(|v| v.status == Status::Original));
        assert!(s.summary().is_empty());
        assert!(s.edit_ops().is_empty());
    }

    #[test]
    fn delete_rename_and_restore() {
        let mut s = base();
        let readme = id_of(&s, "/README");
        let casper = id_of(&s, "/casper");
        s.delete(&[readme]).unwrap();
        s.rename(casper, "live").unwrap();
        let ops = s.edit_ops();
        let tmp = Session::tmp_name(casper);
        assert_eq!(
            ops,
            vec![
                XOp::Rm("/README".into()),
                XOp::Mv("/casper".into(), format!("/{tmp}")),
                XOp::Mv(format!("/{tmp}"), "/live".into()),
            ]
        );
        assert_eq!(s.status(s.node(readme).unwrap()), Status::Deleted);
        assert_eq!(s.status(s.node(casper).unwrap()), Status::Modified);
        // Файл у перейменованому каталозі має новий шлях.
        assert_eq!(s.path_of(id_of(&s, "/live/vmlinuz")), "/live/vmlinuz");
        s.restore(&[readme]).unwrap();
        assert_eq!(s.summary().deleted, 0);
        assert_eq!(s.summary().renamed, 1);
    }

    #[test]
    fn swap_names_uses_temporaries() {
        let mut s = base();
        let a = id_of(&s, "/a");
        let b = id_of(&s, "/b");
        s.rename(a, "c").unwrap();
        s.rename(b, "a").unwrap();
        s.rename(a, "b").unwrap();
        let ops = s.edit_ops();
        // Спочатку обидва йдуть у тимчасові імена, потім — у кінцеві.
        let firsts: Vec<_> = ops.iter().take(2).map(|o| matches!(o, XOp::Mv(_, t) if t.contains(".megaiso-mv-"))).collect();
        assert_eq!(firsts, vec![true, true]);
        assert!(ops.contains(&XOp::Mv(format!("/{}", Session::tmp_name(a)), "/b".into())));
        assert!(ops.contains(&XOp::Mv(format!("/{}", Session::tmp_name(b)), "/a".into())));
    }

    #[test]
    fn nested_rename_paths_are_consistent() {
        let mut s = base();
        let boot = id_of(&s, "/boot");
        let grub = id_of(&s, "/boot/grub");
        s.rename(boot, "BOOT").unwrap();
        s.rename(grub, "g2").unwrap();
        let ops = s.edit_ops();
        let (tb, tg) = (Session::tmp_name(boot), Session::tmp_name(grub));
        assert_eq!(
            ops,
            vec![
                // Глибший перейменовується першим, поки шляхи оригінальні.
                XOp::Mv("/boot/grub".into(), format!("/boot/{tg}")),
                XOp::Mv("/boot".into(), format!("/{tb}")),
                XOp::Mv(format!("/{tb}"), "/BOOT".into()),
                XOp::Mv(format!("/BOOT/{tg}"), "/BOOT/g2".into()),
            ]
        );
    }

    #[test]
    fn host_additions_and_pristine_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("extra");
        std::fs::create_dir_all(d.join("inner")).unwrap();
        std::fs::write(d.join("inner/x.txt"), b"x").unwrap();
        std::fs::write(d.join("y.txt"), b"yy").unwrap();
        let f = dir.path().join("vmlinuz");
        std::fs::write(&f, b"new kernel").unwrap();

        let mut s = base();
        let casper = id_of(&s, "/casper");
        let w = s.add_host_paths(ROOT, std::slice::from_ref(&d)).unwrap();
        assert!(w.is_empty());
        // Заміна існуючого файлу образу.
        let w = s.add_host_paths(casper, std::slice::from_ref(&f)).unwrap();
        assert_eq!(w.len(), 1);
        let ops = s.edit_ops();
        assert!(ops.contains(&XOp::Map(d.clone(), "/extra".into())), "{ops:?}");
        assert!(ops.contains(&XOp::Map(f.clone(), "/casper/vmlinuz".into())));
        assert_eq!(s.summary().replaced, 1);

        // Видалення всередині доданого каталогу → поелементний мапінг.
        let y = id_of(&s, "/extra/y.txt");
        s.delete(&[y]).unwrap();
        let ops = s.edit_ops();
        assert!(ops.contains(&XOp::Mkdir("/extra".into())));
        assert!(ops.contains(&XOp::Map(d.join("inner"), "/extra/inner".into())));
        assert!(!ops.iter().any(|o| matches!(o, XOp::Map(h, _) if h.ends_with("y.txt"))));
        assert_eq!(s.summary().added_files, 1);
    }

    #[test]
    fn new_dir_and_conflicts() {
        let mut s = Session::new_empty("NEW");
        let d = s.mkdir(ROOT, "docs").unwrap();
        assert!(s.mkdir(ROOT, "docs").is_err());
        assert!(s.mkdir(ROOT, "a/b").is_err());
        s.mkdir(d, "sub").unwrap();
        assert_eq!(s.edit_ops(), vec![XOp::Mkdir("/docs".into()), XOp::Mkdir("/docs/sub".into())]);
        s.delete(&[d]).unwrap();
        assert!(s.edit_ops().is_empty());
        assert!(s.list(ROOT).unwrap().is_empty());
    }

    #[test]
    fn deleted_then_readded_same_name() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("README");
        std::fs::write(&f, b"new").unwrap();
        let mut s = base();
        s.delete(&[id_of(&s, "/README")]).unwrap();
        s.add_host_paths(ROOT, std::slice::from_ref(&f)).unwrap();
        let ops = s.edit_ops();
        let rm = ops.iter().position(|o| *o == XOp::Rm("/README".into())).unwrap();
        let map = ops.iter().position(|o| *o == XOp::Map(f.clone(), "/README".into())).unwrap();
        assert!(rm < map);
        // Відновлення конфліктує з доданим файлом.
        let old = s.nodes.values().find(|n| n.deleted).unwrap().id;
        assert!(s.restore(&[old]).is_err());
    }

    #[test]
    fn replace_with_other_name() {
        let dir = tempfile::tempdir().unwrap();
        let esd = dir.path().join("install.esd");
        std::fs::write(&esd, b"esd").unwrap();
        let mut s = Session::from_base(
            "V",
            &[
                BaseEntry { path: "/sources".into(), is_dir: true, size: 0, mtime: None },
                BaseEntry { path: "/sources/install.wim".into(), is_dir: false, size: 10, mtime: None },
            ],
        );
        let wim = id_of(&s, "/sources/install.wim");
        s.replace_with_host(wim, &esd).unwrap();
        let live = s.live_paths();
        assert!(!live.contains_key("/sources/install.wim"));
        assert_eq!(live.get("/sources/install.esd"), Some(&(false, 3)));
        let ops = s.edit_ops();
        assert_eq!(ops[0], XOp::Rm("/sources/install.wim".into()));
        assert_eq!(ops.last(), Some(&XOp::Map(esd.clone(), "/sources/install.esd".into())));
        // Те саме ім'я — заміна вмісту.
        let wim2 = dir.path().join("install.wim");
        std::fs::write(&wim2, b"wim!").unwrap();
        s.restore(&[wim]).unwrap();
        s.replace_with_host(wim, &wim2).unwrap();
        assert_eq!(s.summary().replaced, 1);
    }

    #[test]
    fn extract_sources() {
        let mut s = base();
        let boot = id_of(&s, "/boot");
        assert_eq!(s.extract_source(boot).unwrap(), ExtractSource::Image("/boot".into()));
        s.delete(&[id_of(&s, "/boot/grub/grub.cfg")]).unwrap();
        match s.extract_source(boot).unwrap() {
            ExtractSource::Mixed(items) => {
                assert!(items.iter().any(|(p, src)| p == "grub" && src.is_none()));
                assert!(!items.iter().any(|(p, _)| p.ends_with("grub.cfg")));
            }
            other => panic!("{other:?}"),
        }
    }
}

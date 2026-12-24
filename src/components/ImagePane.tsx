import clsx from "clsx";
import {
  ArrowUp,
  ChevronRight,
  Disc3,
  FolderOpen,
  FolderPlus,
  FolderTree,
  Hammer,
  Layers,
  Loader2,
  PackageOpen,
  Pencil,
  RotateCcw,
  Search,
  Tag as TagIcon,
  Trash2,
  X,
} from "lucide-react";
import { useMemo, useState } from "react";
import {
  actionBuild,
  actionDelete,
  actionExtract,
  actionNewFolder,
  actionNewImage,
  actionOpenImage,
  actionRename,
  actionRestore,
  actionWimFromImage,
  hasChanges,
} from "../lib/actions";
import { api, isWimName, type DirTreeNode, type NodeView } from "../lib/api";
import { bytes, date, plural } from "../lib/format";
import { nextSelection } from "../lib/selection";
import { imageDropKey, useStore } from "../store";
import { FileIcon } from "./FileIcon";
import { Button, IconButton, StatusBadge, Tag } from "./ui";

function TreeNode({ node, depth, current, onOpen }: { node: DirTreeNode; depth: number; current: number; onOpen: (id: number) => void }) {
  const [open, setOpen] = useState(depth < 1);
  const dropHover = useStore((s) => s.dropHover);
  const drag = useStore((s) => s.drag);
  const isDrop = drag?.active && drag.payload.source === "fs" && dropHover === imageDropKey(node.id);
  const has = node.children.length > 0;
  return (
    <div>
      <div
        data-drop={node.status !== "deleted" ? imageDropKey(node.id) : undefined}
        className={clsx(
          "flex h-6 cursor-default items-center gap-1 rounded pr-2 text-[12.5px]",
          node.id === current ? "bg-accent-500/15 text-zinc-900 dark:text-white" : "hover:bg-zinc-100 dark:hover:bg-zinc-800/60",
          node.status === "deleted" && "line-through opacity-50",
          isDrop && "drop-target",
        )}
        style={{ paddingLeft: depth * 12 + 4 }}
        onClick={() => onOpen(node.id)}
      >
        <button
          className={clsx("flex h-4 w-4 items-center justify-center text-zinc-400", !has && "invisible")}
          onClick={(e) => {
            e.stopPropagation();
            setOpen(!open);
          }}
        >
          <ChevronRight className={clsx("h-3 w-3 transition", open && "rotate-90")} />
        </button>
        {node.id === 0 ? (
          <Disc3 className="h-4 w-4 shrink-0 text-accent-600 dark:text-accent-400" />
        ) : (
          <FileIcon name={node.name} isDir />
        )}
        <span
          className={clsx(
            "truncate",
            node.status === "added" && "text-emerald-700 dark:text-emerald-400",
            node.status === "modified" && "text-amber-700 dark:text-amber-400",
          )}
        >
          {node.name}
        </span>
      </div>
      {open && node.children.map((c) => <TreeNode key={c.id} node={c} depth={depth + 1} current={current} onOpen={onOpen} />)}
    </div>
  );
}

function EmptyState() {
  const opening = useStore((s) => s.opening);
  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-4 p-8 text-center" data-drop={imageDropKey(0)}>
      <img src="/app-icon.svg" alt="" className="h-20 w-20 opacity-90" />
      <div>
        <div className="text-[16px] font-semibold">Образ не відкрито</div>
        <div className="mt-1 max-w-sm text-zinc-500">
          Відкрийте ISO / IMG / архів або створіть новий образ і перетягніть файли з лівої панелі чи з файлового менеджера.
        </div>
      </div>
      <div className="flex gap-2">
        <Button variant="primary" icon={opening ? <Loader2 className="h-4 w-4 animate-spin" /> : <FolderOpen className="h-4 w-4" />} onClick={() => void actionOpenImage()} disabled={opening}>
          Відкрити образ
        </Button>
        <Button icon={<Disc3 className="h-4 w-4" />} onClick={() => void actionNewImage()}>
          Новий ISO
        </Button>
      </div>
      <div className="text-[12px] text-zinc-400">
        <span className="kbd">Ctrl</span>+<span className="kbd">O</span> відкрити · <span className="kbd">Ctrl</span>+<span className="kbd">N</span> новий ·
        подвійний клік по .iso ліворуч
      </div>
    </div>
  );
}

export function ImagePane() {
  const session = useStore((s) => s.session);
  const dirView = useStore((s) => s.dirView);
  const tree = useStore((s) => s.tree);
  const selected = useStore((s) => s.imgSelected);
  const anchor = useStore((s) => s.imgAnchor);
  const filter = useStore((s) => s.imgFilter);
  const focused = useStore((s) => s.focused === "image");
  const drag = useStore((s) => s.drag);
  const dropHover = useStore((s) => s.dropHover);
  const opening = useStore((s) => s.opening);
  const { set, goDir, closeImage } = useStore.getState();
  const [showTree, setShowTree] = useState(true);

  const entries = useMemo(() => {
    const f = filter.trim().toLowerCase();
    const all = dirView?.entries ?? [];
    return f ? all.filter((e) => e.name.toLowerCase().includes(f)) : all;
  }, [dirView, filter]);

  const dragFromFs = drag?.active && drag.payload.source === "fs";

  if (!session) {
    return (
      <section
        className={clsx("panel flex min-h-0 min-w-0 flex-col overflow-hidden", dragFromFs && dropHover === imageDropKey(0) && "drop-target")}
        data-drop={imageDropKey(0)}
        onMouseDown={() => set({ focused: "image" })}
      >
        {opening ? (
          <div className="flex flex-1 items-center justify-center gap-2 text-zinc-500">
            <Loader2 className="h-5 w-5 animate-spin" /> Читання образу…
          </div>
        ) : (
          <EmptyState />
        )}
      </section>
    );
  }

  const sum = session.summary;
  const iso = session.iso;
  const activate = (e: NodeView) => {
    if (e.isDir && e.status !== "deleted") void goDir(e.id);
  };

  const onRowMouseDown = (ev: React.MouseEvent, e: NodeView) => {
    set({ focused: "image" });
    if (ev.button !== 0) return;
    const order = entries.map((x) => x.id);
    let sel = selected;
    if (ev.ctrlKey || ev.metaKey || ev.shiftKey || !selected.includes(e.id)) {
      const r = nextSelection(order, selected, anchor, e.id, ev);
      sel = r.selected;
      set({ imgSelected: r.selected, imgAnchor: r.anchor });
    }
    const live = sel.filter((id) => entries.find((x) => x.id === id)?.status !== "deleted");
    if (!ev.shiftKey && !ev.ctrlKey && !ev.metaKey && live.length) {
      const label = live.length === 1 ? (entries.find((x) => x.id === live[0])?.name ?? "") : plural(live.length, "елемент", "елементи", "елементів");
      set({ drag: { payload: { source: "image", ids: live, label }, x: ev.clientX, y: ev.clientY, startX: ev.clientX, startY: ev.clientY, active: false } });
    }
  };

  const onContext = (ev: React.MouseEvent, e: NodeView | null) => {
    ev.preventDefault();
    set({ focused: "image" });
    let sel = selected;
    if (e && !selected.includes(e.id)) {
      sel = [e.id];
      set({ imgSelected: sel, imgAnchor: e.id });
    }
    const nodes = entries.filter((x) => sel.includes(x.id));
    const anyDeleted = nodes.some((n) => n.status === "deleted" || n.status === "modified");
    const anyLive = nodes.some((n) => n.status !== "deleted");
    const items = [
      e?.isDir && e.status !== "deleted" && { label: "Відкрити", icon: <FolderOpen className="h-4 w-4" />, onClick: () => void goDir(e.id) },
      anyLive && { label: "Витягнути в папку ліворуч", icon: <PackageOpen className="h-4 w-4" />, onClick: () => void actionExtract(false) },
      anyLive && { label: "Витягнути в…", icon: <PackageOpen className="h-4 w-4" />, onClick: () => void actionExtract(true) },
      nodes.length === 1 &&
        !nodes[0].isDir &&
        nodes[0].status !== "deleted" &&
        isWimName(nodes[0].name) && {
          label: "Редакції WIM/ESD… (з заміною в образі)",
          icon: <Layers className="h-4 w-4" />,
          onClick: () => void actionWimFromImage(nodes[0]),
        },
      { separator: true, label: "" },
      nodes.length === 1 && anyLive && { label: "Перейменувати", icon: <Pencil className="h-4 w-4" />, shortcut: "F2", onClick: actionRename },
      anyLive && { label: "Видалити з образу", icon: <Trash2 className="h-4 w-4" />, shortcut: "Del", danger: true, onClick: () => void actionDelete() },
      anyDeleted && { label: "Відновити / скасувати зміну", icon: <RotateCcw className="h-4 w-4" />, onClick: () => void actionRestore() },
      { separator: true, label: "" },
      { label: "Нова папка", icon: <FolderPlus className="h-4 w-4" />, onClick: actionNewFolder },
    ].filter(Boolean) as any[];
    set({ menu: { x: ev.clientX, y: ev.clientY, items } });
  };

  const editLabel = () =>
    set({
      dialog: {
        kind: "prompt",
        title: "Мітка тому",
        label: "Мітка (до 32 символів)",
        initial: session.volumeId,
        confirmText: "Зберегти",
        onSubmit: async (v) => {
          await api.sessionSetLabel(v);
          set({ session: { ...session, volumeId: v } });
        },
      },
    });

  const kindTag =
    session.kind === "new"
      ? "новий"
      : session.kind === "iso9660"
        ? "ISO 9660"
        : session.kind.startsWith("udf:")
          ? `UDF ${session.kind.slice(4)}`
          : session.kind.replace("7z:", "7-Zip: ");

  return (
    <section
      className={clsx("panel flex min-h-0 min-w-0 flex-col overflow-hidden", focused && "ring-1 ring-accent-500/30")}
      onMouseDown={() => set({ focused: "image" })}
    >
      <div className="flex items-center gap-1.5 border-b border-zinc-200 px-2 py-1.5 dark:border-zinc-800">
        <Disc3 className="ml-1 h-4 w-4 text-accent-600 dark:text-accent-400" />
        <button
          className="group flex max-w-[220px] items-center gap-1 truncate rounded px-1 text-[12.5px] font-semibold hover:bg-zinc-100 dark:hover:bg-zinc-800"
          onClick={editLabel}
          title="Змінити мітку тому"
        >
          <span className="truncate">{session.volumeId || "(без мітки)"}</span>
          <TagIcon className="h-3 w-3 shrink-0 text-zinc-400 opacity-0 group-hover:opacity-100" />
        </button>
        <div className="flex min-w-0 flex-1 items-center gap-1 overflow-hidden">
          <Tag tone="accent">{kindTag}</Tag>
          {iso?.hasElTorito && <Tag tone="green">завантажувальний</Tag>}
          {iso?.hasRockRidge && <Tag>Rock Ridge</Tag>}
          {iso?.hasJoliet && <Tag>Joliet</Tag>}
          {iso?.hasUdf && !session.kind.startsWith("udf:") && <Tag tone="amber">UDF</Tag>}
          {session.arches?.map((a) => (
            <Tag key={a}>{a}</Tag>
          ))}
        </div>
        <IconButton title="Показати/сховати дерево" active={showTree} onClick={() => setShowTree(!showTree)}>
          <FolderTree className="h-4 w-4" />
        </IconButton>
        <IconButton title="Нова папка" onClick={actionNewFolder}>
          <FolderPlus className="h-4 w-4" />
        </IconButton>
        <IconButton
          title="Закрити образ"
          onClick={() => {
            if (hasChanges() && !window.confirm("Закрити образ без збереження змін?")) return;
            void closeImage();
          }}
        >
          <X className="h-4 w-4" />
        </IconButton>
      </div>

      <div className="flex items-center gap-1 border-b border-zinc-200 px-2 py-1 dark:border-zinc-800">
        <IconButton
          title="Вгору"
          disabled={!dirView || dirView.crumbs.length < 2}
          onClick={() => dirView && dirView.crumbs.length > 1 && void goDir(dirView.crumbs[dirView.crumbs.length - 2].id)}
        >
          <ArrowUp className="h-4 w-4" />
        </IconButton>
        <div className="flex min-w-0 flex-1 items-center overflow-hidden font-mono text-[12px]">
          {dirView?.crumbs.map((c, i) => (
            <span key={c.id} className="flex shrink-0 items-center">
              {i > 1 && <span className="px-0.5 text-zinc-400">/</span>}
              <button className="rounded px-1 hover:bg-zinc-100 dark:hover:bg-zinc-800" onClick={() => void goDir(c.id)}>
                {c.name}
              </button>
            </span>
          ))}
        </div>
        <Search className="h-3.5 w-3.5 text-zinc-400" />
        <input
          className="h-6 w-40 bg-transparent text-[12px] outline-none placeholder:text-zinc-400"
          placeholder="Фільтр…"
          value={filter}
          onChange={(e) => set({ imgFilter: e.target.value })}
        />
      </div>

      <div className="flex min-h-0 flex-1">
        {showTree && tree && (
          <div className="w-52 shrink-0 overflow-auto border-r border-zinc-200 p-1 dark:border-zinc-800">
            <TreeNode node={tree} depth={0} current={dirView?.dirId ?? 0} onOpen={(id) => void goDir(id)} />
          </div>
        )}
        <div
          className={clsx(
            "relative min-h-0 min-w-0 flex-1 overflow-auto",
            dragFromFs && dropHover === imageDropKey(dirView?.dirId ?? 0) && "drop-target",
          )}
          data-drop={imageDropKey(dirView?.dirId ?? 0)}
          onContextMenu={(e) => onContext(e, null)}
          onMouseDown={(e) => {
            if (e.target === e.currentTarget) set({ imgSelected: [] });
          }}
        >
          <div className="grid grid-cols-[minmax(0,1fr)_86px_88px_128px]">
            <div className="th">Ім'я</div>
            <div className="th justify-end">Розмір</div>
            <div className="th">Стан</div>
            <div className="th">Змінено</div>
          </div>
          {entries.map((e) => {
            const sel = selected.includes(e.id);
            const isDropDir = dragFromFs && e.isDir && dropHover === imageDropKey(e.id);
            return (
              <div
                key={e.id}
                data-drop={e.isDir && e.status !== "deleted" ? imageDropKey(e.id) : undefined}
                className={clsx(
                  "row grid grid-cols-[minmax(0,1fr)_86px_88px_128px] gap-0 hover:bg-zinc-100 dark:hover:bg-zinc-800/60",
                  sel && "row-selected hover:bg-accent-500/20",
                  isDropDir && "drop-target",
                )}
                onMouseDown={(ev) => onRowMouseDown(ev, e)}
                onClick={(ev) => {
                  if (!ev.ctrlKey && !ev.metaKey && !ev.shiftKey && selected.length > 1) set({ imgSelected: [e.id], imgAnchor: e.id });
                }}
                onDoubleClick={() => activate(e)}
                onContextMenu={(ev) => {
                  ev.stopPropagation();
                  onContext(ev, e);
                }}
                title={e.source ? `${e.path}\nджерело: ${e.source}` : e.path}
              >
                <div className={clsx("flex min-w-0 items-center gap-2", e.status === "deleted" && "line-through opacity-50")}>
                  <FileIcon name={e.name} isDir={e.isDir} />
                  <span className="truncate">{e.name}</span>
                </div>
                <div className="text-right font-mono text-[11.5px] tabular-nums text-zinc-500">
                  {e.isDir ? (e.childCount ? `${e.childCount} ел.` : "") : bytes(e.size)}
                </div>
                <div className="pl-3">
                  <StatusBadge status={e.status} />
                </div>
                <div className="truncate text-[11.5px] tabular-nums text-zinc-500">{date(e.mtime)}</div>
              </div>
            );
          })}
          {entries.length === 0 && (
            <div className="pointer-events-none p-8 text-center text-zinc-400">
              {filter ? "Нічого не знайдено" : "Порожньо. Перетягніть сюди файли або папки."}
            </div>
          )}
        </div>
      </div>

      <div className="flex items-center gap-3 border-t border-zinc-200 px-3 py-1 text-[11.5px] text-zinc-500 dark:border-zinc-800">
        <span>
          {plural(sum.liveFiles, "файл", "файли", "файлів")} · {bytes(sum.liveBytes)}
        </span>
        {sum.addedFiles + sum.addedDirs > 0 && <span className="text-emerald-600 dark:text-emerald-400">+{sum.addedFiles + sum.addedDirs} додано</span>}
        {sum.deleted > 0 && <span className="text-red-600 dark:text-red-400">−{sum.deleted} видалено</span>}
        {sum.renamed + sum.replaced > 0 && <span className="text-amber-600 dark:text-amber-400">~{sum.renamed + sum.replaced} змінено</span>}
        <span className="flex-1" />
        {selected.length > 0 && <span>вибрано {selected.length}</span>}
        <button
          className="flex items-center gap-1 rounded px-1.5 py-0.5 font-medium text-accent-700 hover:bg-accent-500/10 dark:text-accent-300"
          onClick={actionBuild}
        >
          <Hammer className="h-3.5 w-3.5" /> Зберегти ISO…
        </button>
      </div>
    </section>
  );
}

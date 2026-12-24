import clsx from "clsx";
import {
  ArrowLeft,
  ArrowUp,
  ClipboardCopy,
  Disc3,
  Eye,
  EyeOff,
  FolderOpen,
  GitCompareArrows,
  HardDrive,
  Home,
  Layers,
  PlusSquare,
  RefreshCw,
  Search,
  ShieldCheck,
  Usb,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { isImageName, isWimName, type FsEntry } from "../lib/api";
import { bytes, date, plural } from "../lib/format";
import { nextSelection } from "../lib/selection";
import { fsDropKey, useStore } from "../store";
import { FileIcon } from "./FileIcon";
import { IconButton } from "./ui";

export function FsPane() {
  const listing = useStore((s) => s.fsListing);
  const selected = useStore((s) => s.fsSelected);
  const anchor = useStore((s) => s.fsAnchor);
  const filter = useStore((s) => s.fsFilter);
  const showHidden = useStore((s) => s.showHidden);
  const places = useStore((s) => s.places);
  const history = useStore((s) => s.history);
  const focused = useStore((s) => s.focused === "fs");
  const dropHover = useStore((s) => s.dropHover);
  const drag = useStore((s) => s.drag);
  const { set, loadFs, refreshFs, openImage, addToImage } = useStore.getState();
  const [address, setAddress] = useState("");

  useEffect(() => setAddress(listing?.path ?? ""), [listing?.path]);

  const entries = useMemo(() => {
    const f = filter.trim().toLowerCase();
    const all = listing?.entries ?? [];
    return f ? all.filter((e) => e.name.toLowerCase().includes(f)) : all;
  }, [listing, filter]);

  const selectedSize = useMemo(
    () => entries.filter((e) => selected.includes(e.path)).reduce((a, e) => a + e.size, 0),
    [entries, selected],
  );

  const activate = (e: FsEntry) => {
    if (e.isDir) void loadFs(e.path);
    else if (isImageName(e.name)) void openImage(e.path);
  };

  const goBack = () => {
    const h = useStore.getState().history;
    const prev = h[h.length - 1];
    if (!prev) return;
    set({ history: h.slice(0, -1) });
    void loadFs(prev, false);
  };

  const onRowMouseDown = (ev: React.MouseEvent, e: FsEntry) => {
    set({ focused: "fs" });
    if (ev.button !== 0) return;
    const order = entries.map((x) => x.path);
    let sel = selected;
    if (ev.ctrlKey || ev.metaKey || ev.shiftKey || !selected.includes(e.path)) {
      const r = nextSelection(order, selected, anchor, e.path, ev);
      sel = r.selected;
      set({ fsSelected: r.selected, fsAnchor: r.anchor });
    }
    if (!ev.shiftKey && !ev.ctrlKey && !ev.metaKey && sel.length) {
      const label = sel.length === 1 ? (entries.find((x) => x.path === sel[0])?.name ?? "") : plural(sel.length, "елемент", "елементи", "елементів");
      set({ drag: { payload: { source: "fs", paths: sel, label }, x: ev.clientX, y: ev.clientY, startX: ev.clientX, startY: ev.clientY, active: false } });
    }
  };

  const onRowClick = (ev: React.MouseEvent, e: FsEntry) => {
    if (!ev.ctrlKey && !ev.metaKey && !ev.shiftKey && selected.length > 1) set({ fsSelected: [e.path], fsAnchor: e.path });
  };

  const onContext = (ev: React.MouseEvent, e: FsEntry | null) => {
    ev.preventDefault();
    set({ focused: "fs" });
    let sel = selected;
    if (e && !selected.includes(e.path)) {
      sel = [e.path];
      set({ fsSelected: sel, fsAnchor: e.path });
    }
    const files = (listing?.entries ?? []).filter((x) => sel.includes(x.path));
    const images = files.filter((x) => !x.isDir && isImageName(x.name));
    const plain = files.filter((x) => !x.isDir);
    const items = [
      e?.isDir && { label: "Відкрити папку", icon: <FolderOpen className="h-4 w-4" />, onClick: () => void loadFs(e.path) },
      images.length === 1 && { label: "Відкрити як образ", icon: <Disc3 className="h-4 w-4" />, onClick: () => void openImage(images[0].path) },
      sel.length > 0 && { label: "Додати в образ", icon: <PlusSquare className="h-4 w-4" />, shortcut: "Ins", onClick: () => void addToImage(sel) },
      { separator: true, label: "" },
      plain.length > 0 && {
        label: "Перевірити хеш…",
        icon: <ShieldCheck className="h-4 w-4" />,
        onClick: () => set({ dialog: { kind: "hash", paths: plain.map((x) => x.path) } }),
      },
      plain.length > 0 &&
        plain.every((x) => isWimName(x.name)) && {
          label: plain.length > 1 ? "Об'єднати редакції WIM/ESD…" : "Редакції WIM/ESD…",
          icon: <Layers className="h-4 w-4" />,
          onClick: () => set({ dialog: { kind: "wim", sources: plain.map((x) => x.path) } }),
        },
      images.length === 2 && {
        label: "Порівняти ці образи…",
        icon: <GitCompareArrows className="h-4 w-4" />,
        onClick: () => set({ dialog: { kind: "compare", a: images[0].path, b: images[1].path } }),
      },
      images.length === 1 && {
        label: "Записати на USB / розділ…",
        icon: <Usb className="h-4 w-4" />,
        onClick: () => set({ dialog: { kind: "write", image: images[0].path } }),
      },
      { separator: true, label: "" },
      sel.length > 0 && {
        label: "Копіювати шлях",
        icon: <ClipboardCopy className="h-4 w-4" />,
        onClick: () => void navigator.clipboard.writeText(sel.join("\n")),
      },
      { label: "Оновити", icon: <RefreshCw className="h-4 w-4" />, shortcut: "F5", onClick: () => void refreshFs() },
    ].filter(Boolean) as any[];
    set({ menu: { x: ev.clientX, y: ev.clientY, items } });
  };

  const dragFromImage = drag?.active && drag.payload.source === "image";

  return (
    <section
      className={clsx("panel flex min-h-0 min-w-0 flex-col overflow-hidden", focused && "ring-1 ring-accent-500/30")}
      onMouseDown={() => set({ focused: "fs" })}
    >
      <div className="flex items-center gap-1 border-b border-zinc-200 px-2 py-1.5 dark:border-zinc-800">
        <HardDrive className="ml-1 h-4 w-4 text-zinc-400" />
        <span className="mr-1 text-[12px] font-semibold text-zinc-600 dark:text-zinc-300">Комп'ютер</span>
        <IconButton title="Назад" onClick={goBack} disabled={!history.length}>
          <ArrowLeft className="h-4 w-4" />
        </IconButton>
        <IconButton title="Вгору (Backspace)" onClick={() => listing?.parent && void loadFs(listing.parent)} disabled={!listing?.parent}>
          <ArrowUp className="h-4 w-4" />
        </IconButton>
        <IconButton title="Домівка" onClick={() => places[0] && void loadFs(places[0].path)}>
          <Home className="h-4 w-4" />
        </IconButton>
        <form
          className="min-w-0 flex-1"
          onSubmit={(e) => {
            e.preventDefault();
            void loadFs(address);
          }}
        >
          <input className="input h-7 font-mono text-[12px]" value={address} onChange={(e) => setAddress(e.target.value)} spellCheck={false} />
        </form>
        <select
          className="input h-7 w-auto max-w-[150px] pr-6 text-[12px]"
          value=""
          onChange={(e) => e.target.value && void loadFs(e.target.value)}
          title="Швидкий перехід"
        >
          <option value="">Місця…</option>
          {places.map((p) => (
            <option key={p.path} value={p.path}>
              {p.name}
            </option>
          ))}
        </select>
        <IconButton title={showHidden ? "Сховати приховані" : "Показати приховані"} active={showHidden} onClick={() => {
          set({ showHidden: !showHidden });
          setTimeout(() => void refreshFs(), 0);
        }}>
          {showHidden ? <Eye className="h-4 w-4" /> : <EyeOff className="h-4 w-4" />}
        </IconButton>
        <IconButton title="Оновити (F5)" onClick={() => void refreshFs()}>
          <RefreshCw className="h-4 w-4" />
        </IconButton>
      </div>
      <div className="flex items-center gap-2 border-b border-zinc-200 px-2 py-1 dark:border-zinc-800">
        <Search className="h-3.5 w-3.5 text-zinc-400" />
        <input
          className="h-6 flex-1 bg-transparent text-[12px] outline-none placeholder:text-zinc-400"
          placeholder="Фільтр за іменем…"
          value={filter}
          onChange={(e) => set({ fsFilter: e.target.value })}
        />
      </div>

      <div
        className={clsx("relative min-h-0 flex-1 overflow-auto", dragFromImage && dropHover === fsDropKey(listing?.path ?? "") && "drop-target")}
        data-drop={listing ? fsDropKey(listing.path) : undefined}
        onContextMenu={(e) => onContext(e, null)}
        onMouseDown={(e) => {
          if (e.target === e.currentTarget) set({ fsSelected: [] });
        }}
      >
        <div className="grid grid-cols-[minmax(0,1fr)_90px_130px]">
          <div className="th">Ім'я</div>
          <div className="th justify-end">Розмір</div>
          <div className="th">Змінено</div>
        </div>
        {entries.map((e) => {
          const sel = selected.includes(e.path);
          const isDropDir = dragFromImage && e.isDir && dropHover === fsDropKey(e.path);
          return (
            <div
              key={e.path}
              data-drop={e.isDir ? fsDropKey(e.path) : undefined}
              className={clsx(
                "row grid grid-cols-[minmax(0,1fr)_90px_130px] gap-0 hover:bg-zinc-100 dark:hover:bg-zinc-800/60",
                sel && "row-selected hover:bg-accent-500/20",
                e.hidden && "opacity-60",
                isDropDir && "drop-target",
              )}
              onMouseDown={(ev) => onRowMouseDown(ev, e)}
              onClick={(ev) => onRowClick(ev, e)}
              onDoubleClick={() => activate(e)}
              onContextMenu={(ev) => {
                ev.stopPropagation();
                onContext(ev, e);
              }}
              title={e.path}
            >
              <div className="flex min-w-0 items-center gap-2">
                <FileIcon name={e.name} isDir={e.isDir} symlink={e.isSymlink} />
                <span className="truncate">{e.name}</span>
              </div>
              <div className="text-right font-mono text-[11.5px] tabular-nums text-zinc-500">{e.isDir ? "" : bytes(e.size)}</div>
              <div className="truncate pl-3 text-[11.5px] tabular-nums text-zinc-500">{date(e.mtime)}</div>
            </div>
          );
        })}
        {listing && entries.length === 0 && (
          <div className="p-6 text-center text-zinc-400">{filter ? "Нічого не знайдено" : "Порожня папка"}</div>
        )}
      </div>

      <div className="flex items-center gap-3 border-t border-zinc-200 px-3 py-1 text-[11.5px] text-zinc-500 dark:border-zinc-800">
        <span>{plural(entries.length, "елемент", "елементи", "елементів")}</span>
        {selected.length > 0 && (
          <span>
            вибрано {selected.length}
            {selectedSize > 0 && ` · ${bytes(selectedSize)}`}
          </span>
        )}
        <span className="flex-1" />
        {listing?.freeSpace != null && <span>вільно {bytes(listing.freeSpace)}</span>}
      </div>
    </section>
  );
}

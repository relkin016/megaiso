import type { ReactNode } from "react";
import { create } from "zustand";
import {
  api,
  errorOf,
  type AppError,
  type AppInfo,
  type DirListing,
  type DirTreeNode,
  type DirView,
  type LogLine,
  type Place,
  type SessionInfo,
  type TaskInfo,
} from "./lib/api";

export type Pane = "fs" | "image";

export type DragPayload =
  | { source: "fs"; paths: string[]; label: string }
  | { source: "image"; ids: number[]; label: string };

export type Dialog =
  | { kind: "build" }
  | { kind: "hash"; paths: string[] }
  | { kind: "compare"; a?: string; b?: string }
  | { kind: "write"; image?: string }
  | { kind: "tools" }
  /** Редактор WIM/ESD. `replace` — після збірки замінити цей файл у відкритому образі. */
  | { kind: "wim"; sources?: string[]; replace?: { nodeId: number; name: string } }
  | { kind: "about" }
  | {
      kind: "prompt";
      title: string;
      label: string;
      initial: string;
      confirmText: string;
      onSubmit: (value: string) => Promise<void> | void;
    };

export interface Toast {
  id: number;
  level: "info" | "success" | "warn" | "error";
  text: string;
  hint?: string;
}

export interface ContextMenuItem {
  label: string;
  icon?: ReactNode;
  shortcut?: string;
  danger?: boolean;
  disabled?: boolean;
  separator?: boolean;
  onClick?: () => void;
}

interface Store {
  info: AppInfo | null;
  theme: "light" | "dark";
  layout: "columns" | "rows";
  focused: Pane;
  bottomOpen: boolean;
  bottomTab: "tasks" | "log";

  // Локальна ФС
  fsListing: DirListing | null;
  fsSelected: string[];
  fsAnchor: string | null;
  fsFilter: string;
  showHidden: boolean;
  places: Place[];
  history: string[];

  // Образ
  session: SessionInfo | null;
  dirView: DirView | null;
  tree: DirTreeNode | null;
  imgSelected: number[];
  imgAnchor: number | null;
  imgFilter: string;
  opening: boolean;

  tasks: Record<number, TaskInfo>;
  logs: LogLine[];
  toasts: Toast[];
  dialog: Dialog | null;
  menu: { x: number; y: number; items: ContextMenuItem[] } | null;
  drag: { payload: DragPayload; x: number; y: number; active: boolean; startX: number; startY: number } | null;
  dropHover: string | null;

  set: (p: Partial<Store>) => void;
  toast: (level: Toast["level"], text: string, hint?: string) => void;
  fail: (e: unknown, prefix?: string) => AppError;
  setTheme: (t: "light" | "dark") => void;

  loadFs: (path: string, pushHistory?: boolean) => Promise<void>;
  refreshFs: () => Promise<void>;
  openImage: (path: string) => Promise<void>;
  newImage: (label?: string) => Promise<void>;
  closeImage: () => Promise<void>;
  goDir: (id: number) => Promise<void>;
  refreshImage: () => Promise<void>;
  addToImage: (paths: string[], dirId?: number) => Promise<void>;
  extractTo: (ids: number[], dest: string) => Promise<void>;
  upsertTask: (t: TaskInfo) => void;
  pushLog: (l: LogLine) => void;
}

let toastId = 1;

function savedTheme(): "light" | "dark" {
  try {
    const t = localStorage.getItem("megaiso.theme");
    if (t === "light" || t === "dark") return t;
  } catch {
    /* ignore */
  }
  return matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

function savedLayout(): "columns" | "rows" {
  try {
    return localStorage.getItem("megaiso.layout") === "rows" ? "rows" : "columns";
  } catch {
    return "columns";
  }
}

export const useStore = create<Store>((set, get) => ({
  info: null,
  theme: savedTheme(),
  layout: savedLayout(),
  focused: "fs",
  bottomOpen: true,
  bottomTab: "tasks",

  fsListing: null,
  fsSelected: [],
  fsAnchor: null,
  fsFilter: "",
  showHidden: false,
  places: [],
  history: [],

  session: null,
  dirView: null,
  tree: null,
  imgSelected: [],
  imgAnchor: null,
  imgFilter: "",
  opening: false,

  tasks: {},
  logs: [],
  toasts: [],
  dialog: null,
  menu: null,
  drag: null,
  dropHover: null,

  set: (p) => set(p),

  toast: (level, text, hint) => {
    const id = toastId++;
    set((s) => ({ toasts: [...s.toasts, { id, level, text, hint }].slice(-5) }));
    setTimeout(() => set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })), level === "error" ? 9000 : 4500);
  },

  fail: (e, prefix) => {
    const err = errorOf(e);
    get().toast("error", prefix ? `${prefix}: ${err.message}` : err.message, err.hint);
    return err;
  },

  setTheme: (t) => {
    document.documentElement.classList.toggle("dark", t === "dark");
    try {
      localStorage.setItem("megaiso.theme", t);
    } catch {
      /* ignore */
    }
    set({ theme: t });
  },

  loadFs: async (path, pushHistory = true) => {
    try {
      const listing = await api.fsList(path, get().showHidden);
      const prev = get().fsListing?.path;
      set((s) => ({
        fsListing: listing,
        fsSelected: [],
        fsAnchor: null,
        fsFilter: prev === listing.path ? s.fsFilter : "",
        history: pushHistory && prev && prev !== listing.path ? [...s.history, prev].slice(-50) : s.history,
      }));
      try {
        localStorage.setItem("megaiso.lastDir", listing.path);
      } catch {
        /* ignore */
      }
    } catch (e) {
      get().fail(e);
    }
  },

  refreshFs: async () => {
    const p = get().fsListing?.path;
    if (!p) return;
    try {
      const listing = await api.fsList(p, get().showHidden);
      const names = new Set(listing.entries.map((e) => e.path));
      set((s) => ({ fsListing: listing, fsSelected: s.fsSelected.filter((x) => names.has(x)) }));
    } catch (e) {
      get().fail(e);
    }
  },

  openImage: async (path) => {
    set({ opening: true });
    try {
      const session = await api.sessionOpen(path);
      set({ session, imgSelected: [], imgFilter: "" });
      await get().goDir(0);
      get().toast("success", `Відкрито: ${session.volumeId || path}`);
      for (const w of session.warnings) get().toast("warn", w);
    } catch (e) {
      get().fail(e, "Не вдалося відкрити образ");
    } finally {
      set({ opening: false });
    }
  },

  newImage: async (label) => {
    const session = await api.sessionNew(label ?? "NEW_IMAGE");
    set({ session, imgSelected: [], imgFilter: "" });
    await get().goDir(0);
  },

  closeImage: async () => {
    await api.sessionClose();
    set({ session: null, dirView: null, tree: null, imgSelected: [] });
  },

  goDir: async (id) => {
    try {
      const [dirView, tree] = await Promise.all([api.sessionList(id), api.sessionTree()]);
      set((s) => ({
        dirView,
        tree,
        imgSelected: [],
        imgAnchor: null,
        imgFilter: s.dirView?.dirId === id ? s.imgFilter : "",
        session: s.session ? { ...s.session, summary: dirView.summary } : s.session,
      }));
    } catch (e) {
      get().fail(e);
    }
  },

  refreshImage: async () => {
    const dv = get().dirView;
    if (!dv) return;
    try {
      const [dirView, tree] = await Promise.all([api.sessionList(dv.dirId), api.sessionTree()]);
      const ids = new Set(dirView.entries.map((e) => e.id));
      set((s) => ({
        dirView,
        tree,
        imgSelected: s.imgSelected.filter((i) => ids.has(i)),
        session: s.session ? { ...s.session, summary: dirView.summary } : s.session,
      }));
    } catch (e) {
      // Каталог міг зникнути — повертаємось у корінь.
      await get().goDir(0);
    }
  },

  addToImage: async (paths, dirId) => {
    if (!paths.length) return;
    if (!get().session) await get().newImage();
    const target = dirId ?? get().dirView?.dirId ?? 0;
    try {
      const warnings = await api.sessionAdd(target, paths);
      await get().refreshImage();
      get().toast("success", paths.length === 1 ? "Додано 1 елемент" : `Додано елементів: ${paths.length}`);
      for (const w of warnings.slice(0, 3)) get().toast("warn", w);
    } catch (e) {
      get().fail(e, "Не вдалося додати");
    }
  },

  extractTo: async (ids, dest) => {
    if (!ids.length) return;
    try {
      await api.extractStart(ids, dest);
      set({ bottomOpen: true, bottomTab: "tasks" });
    } catch (e) {
      get().fail(e, "Не вдалося витягнути");
    }
  },

  upsertTask: (t) => {
    const prev = get().tasks[t.id];
    set((s) => ({ tasks: { ...s.tasks, [t.id]: t } }));
    const finished = prev && prev.state !== t.state && (t.state === "done" || t.state === "failed");
    if (finished) {
      if (t.state === "done") {
        get().toast("success", `${t.title}: готово`);
        if (t.kind === "extract" || t.kind === "build") void get().refreshFs();
      } else {
        get().toast("error", `${t.title}: ${t.error?.message ?? t.message}`, t.error?.hint);
      }
    }
  },

  pushLog: (l) => set((s) => ({ logs: s.logs.length > 3000 ? [...s.logs.slice(-2500), l] : [...s.logs, l] })),
}));

export const imageDropKey = (dirId: number) => `img:${dirId}`;
export const fsDropKey = (path: string) => `fs:${path}`;

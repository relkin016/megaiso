import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import clsx from "clsx";
import { useEffect } from "react";
import { BottomPanel } from "./components/BottomPanel";
import { FsPane } from "./components/FsPane";
import { ImagePane } from "./components/ImagePane";
import { ContextMenu, DragGhost, Toasts } from "./components/Overlays";
import { Toolbar } from "./components/Toolbar";
import { BuildDialog } from "./dialogs/BuildDialog";
import { CompareDialog } from "./dialogs/CompareDialog";
import { HashDialog } from "./dialogs/HashDialog";
import { AboutDialog, PromptDialog, ToolsDialog } from "./dialogs/SmallDialogs";
import { WimDialog } from "./dialogs/WimDialog";
import { WriteDialog } from "./dialogs/WriteDialog";
import {
  actionAddSelectedFs,
  actionBuild,
  actionDelete,
  actionNewImage,
  actionOpenImage,
  actionRename,
  hasChanges,
} from "./lib/actions";
import { api, isImageName, type LogLine, type TaskInfo } from "./lib/api";
import { baseName } from "./lib/format";
import { useStore } from "./store";

function dropKeyAt(x: number, y: number): string | null {
  const el = document.elementFromPoint(x, y) as HTMLElement | null;
  return el?.closest<HTMLElement>("[data-drop]")?.dataset.drop ?? null;
}

function Dialogs() {
  const dialog = useStore((s) => s.dialog);
  const session = useStore((s) => s.session);
  if (!dialog) return null;
  switch (dialog.kind) {
    case "build":
      return session ? <BuildDialog /> : null;
    case "hash":
      return <HashDialog initial={dialog.paths} />;
    case "compare":
      return <CompareDialog a={dialog.a} b={dialog.b} />;
    case "write":
      return <WriteDialog image={dialog.image} />;
    case "tools":
      return <ToolsDialog />;
    case "wim":
      return <WimDialog sources={dialog.sources} replace={dialog.replace} />;
    case "about":
      return <AboutDialog />;
    case "prompt":
      return <PromptDialog {...dialog} />;
  }
}

export default function App() {
  const layout = useStore((s) => s.layout);
  const dragging = useStore((s) => !!s.drag?.active);

  // Початкове завантаження та підписка на події бекенду.
  useEffect(() => {
    const s = useStore.getState();
    void api.appInfo().then((info) => s.set({ info }));
    void api.fsPlaces().then((places) => s.set({ places }));
    void (async () => {
      let start: string | null = null;
      try {
        start = localStorage.getItem("megaiso.lastDir");
      } catch {
        /* ignore */
      }
      await s.loadFs(start ?? (await api.fsHome()), false);
      if (!useStore.getState().fsListing) await s.loadFs(await api.fsHome(), false);
    })();
    void api.tasksList().then((ts) => s.set({ tasks: Object.fromEntries(ts.map((t) => [t.id, t])) }));
    void api.logsGet().then((logs) => s.set({ logs }));
    void api.sessionInfo().then((info) => {
      if (info) {
        s.set({ session: info });
        void s.goDir(0);
      }
    });

    const unsubs: Promise<() => void>[] = [
      listen<TaskInfo>("task-update", (e) => useStore.getState().upsertTask(e.payload)),
      listen<LogLine>("log", (e) => useStore.getState().pushLog(e.payload)),
      // Перетягування файлів з системного файлового менеджера.
      getCurrentWebview().onDragDropEvent((e) => {
        const st = useStore.getState();
        const p = e.payload;
        if (p.type === "over") {
          const r = window.devicePixelRatio || 1;
          st.set({ dropHover: dropKeyAt(p.position.x / r, p.position.y / r) });
        } else if (p.type === "drop") {
          const r = window.devicePixelRatio || 1;
          const key = dropKeyAt(p.position.x / r, p.position.y / r);
          st.set({ dropHover: null });
          if (!p.paths.length) return;
          if (key?.startsWith("img:")) {
            const single = p.paths.length === 1 && isImageName(baseName(p.paths[0]));
            if (!st.session && single) void st.openImage(p.paths[0]);
            else void st.addToImage(p.paths, Number(key.slice(4)));
          } else if (p.paths.length === 1 && isImageName(baseName(p.paths[0]))) {
            void st.openImage(p.paths[0]);
          } else {
            st.toast("info", "Перетягніть файли на панель образу, щоб додати їх");
          }
        } else {
          st.set({ dropHover: null });
        }
      }),
    ];
    return () => {
      unsubs.forEach((u) => void u.then((f) => f()));
    };
  }, []);

  // Внутрішнє перетягування між панелями (на мишачих подіях — працює разом із системним DnD).
  useEffect(() => {
    const move = (e: MouseEvent) => {
      const st = useStore.getState();
      const d = st.drag;
      if (!d) return;
      if (!(e.buttons & 1)) {
        st.set({ drag: null, dropHover: null });
        return;
      }
      const active = d.active || Math.hypot(e.clientX - d.startX, e.clientY - d.startY) > 6;
      st.set({ drag: { ...d, x: e.clientX, y: e.clientY, active }, dropHover: active ? dropKeyAt(e.clientX, e.clientY) : null });
    };
    const up = (e: MouseEvent) => {
      const st = useStore.getState();
      const d = st.drag;
      if (!d) return;
      st.set({ drag: null, dropHover: null });
      if (!d.active) return;
      const key = dropKeyAt(e.clientX, e.clientY);
      if (!key) return;
      if (d.payload.source === "fs" && key.startsWith("img:")) {
        void st.addToImage(d.payload.paths, Number(key.slice(4)));
      } else if (d.payload.source === "image" && key.startsWith("fs:")) {
        void st.extractTo(d.payload.ids, key.slice(3));
      }
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    return () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
  }, []);

  // Гарячі клавіші.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const st = useStore.getState();
      const t = e.target as HTMLElement;
      const typing = t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT";
      const ctrl = e.ctrlKey || e.metaKey;
      if (st.dialog) return;
      if (ctrl && e.key.toLowerCase() === "o") {
        e.preventDefault();
        void actionOpenImage();
      } else if (ctrl && e.key.toLowerCase() === "s") {
        e.preventDefault();
        actionBuild();
      } else if (ctrl && e.key.toLowerCase() === "n") {
        e.preventDefault();
        void actionNewImage();
      } else if (typing) {
        return;
      } else if (e.key === "F5") {
        e.preventDefault();
        void (st.focused === "fs" ? st.refreshFs() : st.refreshImage());
      } else if (ctrl && e.key.toLowerCase() === "a") {
        e.preventDefault();
        if (st.focused === "fs") st.set({ fsSelected: st.fsListing?.entries.map((x) => x.path) ?? [] });
        else st.set({ imgSelected: st.dirView?.entries.map((x) => x.id) ?? [] });
      } else if (st.focused === "image") {
        if (e.key === "Delete") void actionDelete();
        else if (e.key === "F2") actionRename();
        else if (e.key === "Backspace") {
          const c = st.dirView?.crumbs;
          if (c && c.length > 1) void st.goDir(c[c.length - 2].id);
        } else if (e.key === "Enter") {
          const n = st.dirView?.entries.find((x) => x.id === st.imgSelected[0]);
          if (n?.isDir && n.status !== "deleted") void st.goDir(n.id);
        }
      } else if (st.focused === "fs") {
        if (e.key === "Insert") actionAddSelectedFs();
        else if (e.key === "Backspace" && st.fsListing?.parent) void st.loadFs(st.fsListing.parent);
        else if (e.key === "Enter") {
          const n = st.fsListing?.entries.find((x) => x.path === st.fsSelected[0]);
          if (n?.isDir) void st.loadFs(n.path);
          else if (n && isImageName(n.name)) void st.openImage(n.path);
        }
      }
    };
    const beforeUnload = (e: BeforeUnloadEvent) => {
      if (hasChanges()) e.preventDefault();
    };
    window.addEventListener("keydown", key);
    window.addEventListener("beforeunload", beforeUnload);
    return () => {
      window.removeEventListener("keydown", key);
      window.removeEventListener("beforeunload", beforeUnload);
    };
  }, []);

  return (
    <div className={clsx("flex h-full flex-col", dragging && "cursor-grabbing")}>
      <Toolbar />
      <main className={clsx("grid min-h-0 flex-1 gap-2 p-2", layout === "columns" ? "grid-cols-2" : "grid-rows-2")}>
        {layout === "columns" ? (
          <>
            <FsPane />
            <ImagePane />
          </>
        ) : (
          <>
            <ImagePane />
            <FsPane />
          </>
        )}
      </main>
      <BottomPanel />
      <Dialogs />
      <ContextMenu />
      <DragGhost />
      <Toasts />
    </div>
  );
}

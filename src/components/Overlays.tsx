import clsx from "clsx";
import { AlertOctagon, AlertTriangle, CheckCircle2, Info, X } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useStore } from "../store";

export function ContextMenu() {
  const menu = useStore((s) => s.menu);
  const set = useStore((s) => s.set);
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ x: 0, y: 0 });

  useLayoutEffect(() => {
    if (!menu || !ref.current) return;
    const r = ref.current.getBoundingClientRect();
    setPos({
      x: Math.min(menu.x, window.innerWidth - r.width - 6),
      y: Math.min(menu.y, window.innerHeight - r.height - 6),
    });
  }, [menu]);

  useEffect(() => {
    if (!menu) return;
    const close = (e: Event) => {
      if (ref.current && e.target instanceof Node && ref.current.contains(e.target)) return;
      set({ menu: null });
    };
    const key = (e: KeyboardEvent) => e.key === "Escape" && set({ menu: null });
    window.addEventListener("mousedown", close, true);
    window.addEventListener("blur", close);
    window.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("mousedown", close, true);
      window.removeEventListener("blur", close);
      window.removeEventListener("keydown", key);
    };
  }, [menu, set]);

  if (!menu) return null;
  // Прибираємо зайві/подвійні роздільники.
  const items = menu.items.filter((it, i, arr) => !it.separator || (i > 0 && i < arr.length - 1 && !arr[i - 1].separator));
  return (
    <div
      ref={ref}
      className="panel fixed z-[60] min-w-[220px] py-1 shadow-pop"
      style={{ left: pos.x || menu.x, top: pos.y || menu.y }}
    >
      {items.map((it, i) =>
        it.separator ? (
          <div key={i} className="my-1 h-px bg-zinc-200 dark:bg-zinc-800" />
        ) : (
          <button
            key={i}
            disabled={it.disabled}
            className={clsx(
              "flex w-full items-center gap-2.5 px-3 py-1.5 text-left text-[13px] disabled:opacity-40",
              it.danger ? "text-red-600 hover:bg-red-500/10 dark:text-red-400" : "hover:bg-accent-500/10",
            )}
            onClick={() => {
              set({ menu: null });
              it.onClick?.();
            }}
          >
            <span className="w-4 text-zinc-500">{it.icon}</span>
            <span className="flex-1">{it.label}</span>
            {it.shortcut && <span className="kbd">{it.shortcut}</span>}
          </button>
        ),
      )}
    </div>
  );
}

export function DragGhost() {
  const drag = useStore((s) => s.drag);
  const hover = useStore((s) => s.dropHover);
  if (!drag?.active) return null;
  const toImage = drag.payload.source === "fs";
  const valid = hover && (toImage ? hover.startsWith("img:") : hover.startsWith("fs:"));
  return (
    <div className="pointer-events-none fixed z-[70]" style={{ left: drag.x + 14, top: drag.y + 10 }}>
      <div
        className={clsx(
          "rounded-lg px-2.5 py-1.5 text-[12px] font-medium shadow-pop",
          valid ? "bg-accent-600 text-white" : "bg-zinc-800 text-zinc-100",
        )}
      >
        {valid ? (toImage ? "Додати в образ: " : "Витягнути: ") : ""}
        {drag.payload.label}
      </div>
    </div>
  );
}

const TOAST = {
  info: { icon: Info, cls: "text-sky-500" },
  success: { icon: CheckCircle2, cls: "text-emerald-500" },
  warn: { icon: AlertTriangle, cls: "text-amber-500" },
  error: { icon: AlertOctagon, cls: "text-red-500" },
};

export function Toasts() {
  const toasts = useStore((s) => s.toasts);
  const set = useStore((s) => s.set);
  return (
    <div className="fixed bottom-14 right-4 z-[80] flex w-[380px] flex-col gap-2">
      {toasts.map((t) => {
        const s = TOAST[t.level];
        const I = s.icon;
        return (
          <div key={t.id} className="panel flex gap-2.5 p-3 shadow-pop">
            <I className={clsx("mt-0.5 h-4 w-4 shrink-0", s.cls)} />
            <div className="min-w-0 flex-1">
              <div className="selectable break-words text-[13px]">{t.text}</div>
              {t.hint && <div className="selectable mt-1 break-words font-mono text-[11.5px] text-zinc-500">{t.hint}</div>}
            </div>
            <button className="text-zinc-400 hover:text-zinc-700" onClick={() => set({ toasts: toasts.filter((x) => x.id !== t.id) })}>
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        );
      })}
    </div>
  );
}

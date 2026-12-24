import clsx from "clsx";
import {
  Columns2,
  Disc3,
  FilePlus2,
  FolderOpen,
  FolderPlus,
  GitCompareArrows,
  Hammer,
  Layers,
  Moon,
  PackageOpen,
  Rows2,
  ShieldCheck,
  Sun,
  Trash2,
  Usb,
  Wrench,
} from "lucide-react";
import type { ReactNode } from "react";
import {
  actionAddFiles,
  actionBuild,
  actionCompare,
  actionDelete,
  actionExtract,
  actionHash,
  actionNewImage,
  actionOpenImage,
  actionWim,
  actionWrite,
} from "../lib/actions";
import { useStore } from "../store";

function TB({
  icon,
  label,
  onClick,
  disabled,
  title,
  primary,
}: {
  icon: ReactNode;
  label: string;
  onClick: () => void;
  disabled?: boolean;
  title?: string;
  primary?: boolean;
}) {
  return (
    <button
      onClick={onClick}
      disabled={disabled}
      title={title ?? label}
      className={clsx(
        "group flex h-[52px] min-w-[64px] flex-col items-center justify-center gap-1 rounded-lg px-2 text-[11.5px] font-medium transition",
        "disabled:cursor-not-allowed disabled:opacity-35",
        primary
          ? "text-accent-700 hover:bg-accent-500/10 dark:text-accent-300"
          : "text-zinc-600 hover:bg-zinc-200/70 hover:text-zinc-900 dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100",
      )}
    >
      <span className="[&>svg]:h-[20px] [&>svg]:w-[20px]">{icon}</span>
      <span className="whitespace-nowrap">{label}</span>
    </button>
  );
}

const Sep = () => <div className="mx-1 h-9 w-px bg-zinc-200 dark:bg-zinc-800" />;

export function Toolbar() {
  const session = useStore((s) => s.session);
  const imgSelected = useStore((s) => s.imgSelected);
  const theme = useStore((s) => s.theme);
  const layout = useStore((s) => s.layout);
  const setTheme = useStore((s) => s.setTheme);
  const set = useStore((s) => s.set);
  const info = useStore((s) => s.info);

  return (
    <header className="flex items-center gap-0.5 border-b border-zinc-200 bg-white/80 px-2 py-1 backdrop-blur dark:border-zinc-800 dark:bg-zinc-900/80">
      <button
        className="mr-2 flex items-center gap-2 rounded-lg px-2 py-1 hover:bg-zinc-100 dark:hover:bg-zinc-800"
        onClick={() => set({ dialog: { kind: "about" } })}
        title="Про програму"
      >
        <img src="/app-icon.svg" alt="" className="h-8 w-8" />
        <div className="text-left leading-tight">
          <div className="text-[14px] font-semibold tracking-tight">MegaISO</div>
          <div className="text-[10.5px] text-zinc-500">v{info?.version ?? "…"}</div>
        </div>
      </button>
      <Sep />
      <TB icon={<Disc3 />} label="Новий ISO" onClick={() => void actionNewImage()} title="Створити новий образ (Ctrl+N)" />
      <TB icon={<FolderOpen />} label="Відкрити" onClick={() => void actionOpenImage()} title="Відкрити образ (Ctrl+O)" />
      <TB icon={<Hammer />} label="Зберегти ISO" primary onClick={actionBuild} disabled={!session} title="Зібрати новий ISO (Ctrl+S)" />
      <Sep />
      <TB icon={<FilePlus2 />} label="Додати файли" onClick={() => void actionAddFiles(false)} />
      <TB icon={<FolderPlus />} label="Додати папку" onClick={() => void actionAddFiles(true)} />
      <TB icon={<Trash2 />} label="Видалити" onClick={() => void actionDelete()} disabled={!session || !imgSelected.length} title="Видалити з образу (Del)" />
      <TB icon={<PackageOpen />} label="Витягнути" onClick={() => void actionExtract(true)} disabled={!session || !imgSelected.length} />
      <Sep />
      <TB icon={<ShieldCheck />} label="Хеш" onClick={actionHash} title="SHA-256 / MD5" />
      <TB icon={<GitCompareArrows />} label="Порівняти" onClick={actionCompare} title="Порівняти два образи" />
      <TB icon={<Usb />} label="Записати" onClick={actionWrite} title="Записати на USB або розділ" />
      <TB icon={<Layers />} label="WIM/ESD" onClick={actionWim} title="WIM ↔ ESD, видалення та об'єднання редакцій Windows" />
      <div className="flex-1" />
      <TB icon={<Wrench />} label="Утиліти" onClick={() => set({ dialog: { kind: "tools" } })} title="Стан зовнішніх утиліт" />
      <TB
        icon={layout === "columns" ? <Rows2 /> : <Columns2 />}
        label="Розкладка"
        onClick={() => {
          const l = layout === "columns" ? "rows" : "columns";
          try {
            localStorage.setItem("megaiso.layout", l);
          } catch {
            /* ignore */
          }
          set({ layout: l });
        }}
        title="Панелі поруч / одна над одною"
      />
      <TB
        icon={theme === "dark" ? <Sun /> : <Moon />}
        label={theme === "dark" ? "Світла" : "Темна"}
        onClick={() => setTheme(theme === "dark" ? "light" : "dark")}
      />
    </header>
  );
}

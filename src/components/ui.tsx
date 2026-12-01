import clsx from "clsx";
import { AlertOctagon, AlertTriangle, CheckCircle2, Info, Loader2, X } from "lucide-react";
import { useEffect, type ButtonHTMLAttributes, type ReactNode } from "react";
import type { Check, NodeStatus } from "../lib/api";

type Variant = "default" | "primary" | "danger" | "ghost";

export function Button({
  variant = "default",
  icon,
  children,
  className,
  busy,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: Variant; icon?: ReactNode; busy?: boolean }) {
  return (
    <button
      {...rest}
      disabled={rest.disabled || busy}
      className={clsx(
        "inline-flex h-8 items-center justify-center gap-1.5 rounded-md px-3 text-[13px] font-medium transition",
        "disabled:cursor-not-allowed disabled:opacity-45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-500/40",
        variant === "primary" && "bg-accent-600 text-white shadow-sm hover:bg-accent-700 active:bg-accent-800",
        variant === "danger" && "bg-red-600 text-white shadow-sm hover:bg-red-700",
        variant === "default" &&
          "border border-zinc-300 bg-white text-zinc-700 hover:bg-zinc-50 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-200 dark:hover:bg-zinc-700",
        variant === "ghost" && "text-zinc-600 hover:bg-zinc-200/70 dark:text-zinc-300 dark:hover:bg-zinc-800",
        className,
      )}
    >
      {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : icon}
      {children}
    </button>
  );
}

export function IconButton({
  title,
  children,
  active,
  className,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { title: string; active?: boolean }) {
  return (
    <button
      title={title}
      aria-label={title}
      {...rest}
      className={clsx(
        "inline-flex h-7 w-7 items-center justify-center rounded-md text-zinc-500 transition hover:bg-zinc-200/80 hover:text-zinc-800 disabled:opacity-40 disabled:hover:bg-transparent dark:text-zinc-400 dark:hover:bg-zinc-800 dark:hover:text-zinc-100",
        active && "bg-zinc-200 text-zinc-900 dark:bg-zinc-800 dark:text-white",
        className,
      )}
    >
      {children}
    </button>
  );
}

export function Modal({
  title,
  icon,
  onClose,
  children,
  footer,
  width = "max-w-2xl",
  closable = true,
}: {
  title: string;
  icon?: ReactNode;
  onClose: () => void;
  children: ReactNode;
  footer?: ReactNode;
  width?: string;
  closable?: boolean;
}) {
  useEffect(() => {
    const h = (e: KeyboardEvent) => {
      if (e.key === "Escape" && closable) onClose();
    };
    window.addEventListener("keydown", h);
    return () => window.removeEventListener("keydown", h);
  }, [onClose, closable]);
  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-zinc-950/40 p-6 backdrop-blur-[2px]">
      <div className={clsx("panel flex max-h-full w-full flex-col overflow-hidden shadow-pop", width)}>
        <div className="flex items-center gap-2 border-b border-zinc-200 px-4 py-3 dark:border-zinc-800">
          {icon && <span className="text-accent-600 dark:text-accent-400">{icon}</span>}
          <h2 className="flex-1 text-[15px] font-semibold">{title}</h2>
          {closable && (
            <IconButton title="Закрити (Esc)" onClick={onClose}>
              <X className="h-4 w-4" />
            </IconButton>
          )}
        </div>
        <div className="min-h-0 flex-1 overflow-auto px-4 py-4">{children}</div>
        {footer && (
          <div className="flex items-center justify-end gap-2 border-t border-zinc-200 bg-zinc-50 px-4 py-3 dark:border-zinc-800 dark:bg-zinc-900/60">
            {footer}
          </div>
        )}
      </div>
    </div>
  );
}

const LEVEL_STYLE = {
  ok: { icon: CheckCircle2, cls: "text-emerald-600 dark:text-emerald-400" },
  info: { icon: Info, cls: "text-sky-600 dark:text-sky-400" },
  warn: { icon: AlertTriangle, cls: "text-amber-600 dark:text-amber-400" },
  block: { icon: AlertOctagon, cls: "text-red-600 dark:text-red-400" },
};

export function CheckList({ checks }: { checks: Check[] }) {
  const order = { block: 0, warn: 1, info: 2, ok: 3 };
  const sorted = [...checks].sort((a, b) => order[a.level] - order[b.level]);
  return (
    <ul className="space-y-1.5">
      {sorted.map((c, i) => {
        const s = LEVEL_STYLE[c.level];
        const Ico = s.icon;
        return (
          <li key={i} className="flex gap-2 text-[13px] leading-snug">
            <Ico className={clsx("mt-0.5 h-4 w-4 shrink-0", s.cls)} />
            <div>
              <div className={clsx(c.level === "block" && "font-medium text-red-700 dark:text-red-300")}>{c.message}</div>
              {c.hint && <div className="selectable mt-0.5 font-mono text-[12px] text-zinc-500">{c.hint}</div>}
            </div>
          </li>
        );
      })}
    </ul>
  );
}

const STATUS = {
  original: null,
  added: { text: "додано", cls: "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300" },
  modified: { text: "змінено", cls: "bg-amber-500/15 text-amber-700 dark:text-amber-300" },
  deleted: { text: "видалено", cls: "bg-red-500/15 text-red-700 dark:text-red-300" },
};

export function StatusBadge({ status }: { status: NodeStatus }) {
  const s = STATUS[status];
  if (!s) return null;
  return <span className={clsx("rounded px-1.5 py-px text-[10.5px] font-medium", s.cls)}>{s.text}</span>;
}

export function Tag({ children, tone = "zinc" }: { children: ReactNode; tone?: "zinc" | "accent" | "green" | "amber" | "red" }) {
  return (
    <span
      className={clsx(
        "inline-flex items-center gap-1 rounded-md px-1.5 py-px text-[11px] font-medium",
        tone === "zinc" && "bg-zinc-200/70 text-zinc-600 dark:bg-zinc-800 dark:text-zinc-400",
        tone === "accent" && "bg-accent-500/15 text-accent-700 dark:text-accent-300",
        tone === "green" && "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300",
        tone === "amber" && "bg-amber-500/15 text-amber-700 dark:text-amber-300",
        tone === "red" && "bg-red-500/15 text-red-700 dark:text-red-300",
      )}
    >
      {children}
    </span>
  );
}

export function ProgressBar({ value, state }: { value: number | null; state?: string }) {
  const indeterminate = value == null;
  return (
    <div className="relative h-1.5 w-full overflow-hidden rounded-full bg-zinc-200 dark:bg-zinc-800">
      <div
        className={clsx(
          "absolute inset-y-0 left-0 rounded-full transition-[width] duration-200",
          state === "failed" ? "bg-red-500" : state === "done" ? "bg-emerald-500" : state === "cancelled" ? "bg-zinc-400" : "bg-accent-500",
          indeterminate && "w-1/3 animate-[slide_1.2s_ease-in-out_infinite]",
        )}
        style={indeterminate ? undefined : { width: `${Math.round((value ?? 0) * 100)}%` }}
      />
      <style>{`@keyframes slide{0%{left:-33%}100%{left:100%}}`}</style>
    </div>
  );
}

export function Field({ label, children, hint }: { label: string; children: ReactNode; hint?: ReactNode }) {
  return (
    <label className="block">
      <span className="mb-1 block text-[12px] font-medium text-zinc-600 dark:text-zinc-400">{label}</span>
      {children}
      {hint && <span className="mt-1 block text-[12px] text-zinc-500">{hint}</span>}
    </label>
  );
}

export function Checkbox({ checked, onChange, children, disabled }: { checked: boolean; onChange: (v: boolean) => void; children: ReactNode; disabled?: boolean }) {
  return (
    <label className={clsx("flex cursor-pointer items-start gap-2 text-[13px]", disabled && "cursor-not-allowed opacity-50")}>
      <input
        type="checkbox"
        className="mt-0.5 h-4 w-4 accent-accent-600"
        checked={checked}
        disabled={disabled}
        onChange={(e) => onChange(e.target.checked)}
      />
      <span>{children}</span>
    </label>
  );
}

export function CopyButton({ text, label = "Копіювати" }: { text: string; label?: string }) {
  return (
    <button
      className="rounded px-1.5 py-0.5 text-[11px] text-accent-700 hover:bg-accent-500/10 dark:text-accent-300"
      onClick={() => void navigator.clipboard.writeText(text)}
    >
      {label}
    </button>
  );
}

import clsx from "clsx";
import { ChevronDown, ChevronUp, CircleStop, ListChecks, ScrollText, Trash } from "lucide-react";
import { useEffect, useMemo, useRef } from "react";
import { api } from "../lib/api";
import { time } from "../lib/format";
import { useStore } from "../store";
import { CopyButton, IconButton, ProgressBar } from "./ui";

const STATE_LABEL = {
  queued: "у черзі",
  running: "виконується",
  done: "готово",
  failed: "помилка",
  cancelled: "скасовано",
};

const LOG_CLS: Record<string, string> = {
  error: "text-red-600 dark:text-red-400",
  warn: "text-amber-600 dark:text-amber-400",
  success: "text-emerald-600 dark:text-emerald-400",
  info: "text-zinc-600 dark:text-zinc-400",
};

export function BottomPanel() {
  const open = useStore((s) => s.bottomOpen);
  const tab = useStore((s) => s.bottomTab);
  const tasksMap = useStore((s) => s.tasks);
  const logs = useStore((s) => s.logs);
  const set = useStore((s) => s.set);
  const logRef = useRef<HTMLDivElement>(null);

  const tasks = useMemo(() => Object.values(tasksMap).sort((a, b) => b.id - a.id), [tasksMap]);
  const active = tasks.filter((t) => t.state === "running" || t.state === "queued");
  const current = tasks.find((t) => t.state === "running");

  useEffect(() => {
    const el = logRef.current;
    if (el && el.scrollHeight - el.scrollTop - el.clientHeight < 80) el.scrollTop = el.scrollHeight;
  }, [logs, open, tab]);

  return (
    <footer className="panel mx-2 mb-2 flex flex-col overflow-hidden">
      <div className="flex h-8 items-center gap-2 px-2">
        <button
          className={clsx("flex items-center gap-1.5 rounded px-2 py-1 text-[12px] font-medium", tab === "tasks" && open ? "bg-zinc-200/80 dark:bg-zinc-800" : "text-zinc-500 hover:text-zinc-800 dark:hover:text-zinc-200")}
          onClick={() => set({ bottomTab: "tasks", bottomOpen: true })}
        >
          <ListChecks className="h-3.5 w-3.5" /> Задачі
          {active.length > 0 && <span className="rounded-full bg-accent-600 px-1.5 text-[10px] text-white">{active.length}</span>}
        </button>
        <button
          className={clsx("flex items-center gap-1.5 rounded px-2 py-1 text-[12px] font-medium", tab === "log" && open ? "bg-zinc-200/80 dark:bg-zinc-800" : "text-zinc-500 hover:text-zinc-800 dark:hover:text-zinc-200")}
          onClick={() => set({ bottomTab: "log", bottomOpen: true })}
        >
          <ScrollText className="h-3.5 w-3.5" /> Лог
        </button>
        <div className="flex min-w-0 flex-1 items-center gap-3 px-2">
          {current ? (
            <>
              <span className="max-w-[40%] truncate text-[12px] text-zinc-600 dark:text-zinc-300">{current.title}</span>
              <div className="w-48 shrink-0">
                <ProgressBar value={current.progress} state={current.state} />
              </div>
              <span className="truncate text-[11.5px] text-zinc-500">{current.message}</span>
            </>
          ) : (
            <span className="text-[12px] text-zinc-400">Немає активних задач</span>
          )}
        </div>
        {tab === "tasks" && open && (
          <IconButton title="Прибрати завершені" onClick={() => void api.tasksClear().then(() => set({ tasks: Object.fromEntries(tasks.filter((t) => t.state === "running" || t.state === "queued").map((t) => [t.id, t])) }))}>
            <Trash className="h-3.5 w-3.5" />
          </IconButton>
        )}
        {tab === "log" && open && (
          <IconButton title="Очистити лог" onClick={() => set({ logs: [] })}>
            <Trash className="h-3.5 w-3.5" />
          </IconButton>
        )}
        <IconButton title={open ? "Згорнути" : "Розгорнути"} onClick={() => set({ bottomOpen: !open })}>
          {open ? <ChevronDown className="h-4 w-4" /> : <ChevronUp className="h-4 w-4" />}
        </IconButton>
      </div>
      {open && (
        <div className="h-40 border-t border-zinc-200 dark:border-zinc-800">
          {tab === "tasks" ? (
            <div className="h-full overflow-auto">
              {tasks.length === 0 && <div className="p-4 text-center text-zinc-400">Тут з'являтимуться збірка, витягування, хеші, порівняння і запис.</div>}
              {tasks.map((t) => (
                <div key={t.id} className="flex items-center gap-3 border-b border-zinc-100 px-3 py-1.5 dark:border-zinc-800/60">
                  <div className="w-64 min-w-0">
                    <div className="truncate text-[12.5px] font-medium">{t.title}</div>
                    <div
                      className={clsx(
                        "text-[11px]",
                        t.state === "failed" ? "text-red-600 dark:text-red-400" : t.state === "done" ? "text-emerald-600 dark:text-emerald-400" : "text-zinc-500",
                      )}
                    >
                      {STATE_LABEL[t.state]}
                      {t.progress != null && t.state === "running" && ` · ${Math.round(t.progress * 100)}%`}
                    </div>
                  </div>
                  <div className="w-56 shrink-0">
                    <ProgressBar value={t.state === "running" || t.state === "queued" ? t.progress : 1} state={t.state} />
                  </div>
                  <div className="selectable min-w-0 flex-1 truncate text-[12px] text-zinc-500" title={t.error ? `${t.error.message}${t.error.hint ? `\n${t.error.hint}` : ""}` : t.message}>
                    {t.error
                      ? `${t.error.message}${t.error.hint ? ` — ${t.error.hint}` : ""}`
                      : t.state === "done" && t.kind === "build" && t.result?.sha256
                        ? `SHA-256: ${t.result.sha256}`
                        : t.message}
                  </div>
                  {t.state === "done" && t.kind === "build" && t.result?.sha256 && <CopyButton text={t.result.sha256} />}
                  {(t.state === "running" || t.state === "queued") && (
                    <IconButton title="Скасувати" onClick={() => void api.taskCancel(t.id)}>
                      <CircleStop className="h-4 w-4 text-red-500" />
                    </IconButton>
                  )}
                </div>
              ))}
            </div>
          ) : (
            <div ref={logRef} className="selectable h-full overflow-auto px-3 py-1 font-mono text-[11.5px] leading-[18px]">
              {logs.map((l, i) => (
                <div key={i} className="flex gap-2">
                  <span className="shrink-0 text-zinc-400">{time(l.ts)}</span>
                  <span className={clsx("whitespace-pre-wrap break-all", LOG_CLS[l.level] ?? LOG_CLS.info)}>{l.message}</span>
                </div>
              ))}
              {logs.length === 0 && <div className="p-3 text-center font-sans text-zinc-400">Лог порожній</div>}
            </div>
          )}
        </div>
      )}
    </footer>
  );
}

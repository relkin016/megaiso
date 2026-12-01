import { open } from "@tauri-apps/plugin-dialog";
import clsx from "clsx";
import { CheckCircle2, FilePlus2, ShieldCheck, X, XCircle } from "lucide-react";
import { useState } from "react";
import { Button, Checkbox, CopyButton, Field, Modal, ProgressBar } from "../components/ui";
import { api, type HashOutcome } from "../lib/api";
import { baseName, bytes } from "../lib/format";
import { useStore } from "../store";

export function HashDialog({ initial }: { initial: string[] }) {
  const tasks = useStore((s) => s.tasks);
  const { set, fail } = useStore.getState();
  const [paths, setPaths] = useState<string[]>(initial);
  const [sha, setSha] = useState(true);
  const [md5, setMd5] = useState(true);
  const [expected, setExpected] = useState("");
  const [taskId, setTaskId] = useState<number | null>(null);
  const task = taskId != null ? tasks[taskId] : null;
  const results: HashOutcome[] | null = task?.state === "done" ? task.result : null;
  const running = task && (task.state === "running" || task.state === "queued");

  const add = async () => {
    const p = await open({ title: "Файли для перевірки", multiple: true });
    const list = Array.isArray(p) ? p : typeof p === "string" ? [p] : [];
    setPaths([...new Set([...paths, ...list])]);
  };

  const start = async () => {
    try {
      setTaskId(await api.hashStart(paths, { sha256: sha, md5 }, expected.trim() || null));
    } catch (e) {
      fail(e);
    }
  };

  return (
    <Modal
      title="Контрольні суми SHA-256 / MD5"
      icon={<ShieldCheck className="h-5 w-5" />}
      onClose={() => set({ dialog: null })}
      width="max-w-3xl"
      footer={
        <>
          <Button onClick={() => set({ dialog: null })}>Закрити</Button>
          {running ? (
            <Button variant="danger" onClick={() => void api.taskCancel(task!.id)}>
              Зупинити
            </Button>
          ) : (
            <Button variant="primary" disabled={!paths.length || (!sha && !md5 && !expected)} onClick={() => void start()}>
              {results ? "Порахувати знову" : "Порахувати"}
            </Button>
          )}
        </>
      }
    >
      <div className="mb-2 flex items-center justify-between">
        <span className="text-[12px] font-medium text-zinc-600 dark:text-zinc-400">Файли ({paths.length})</span>
        <Button variant="ghost" icon={<FilePlus2 className="h-4 w-4" />} onClick={() => void add()}>
          Додати
        </Button>
      </div>
      <div className="max-h-32 overflow-auto rounded-md border border-zinc-200 dark:border-zinc-800">
        {paths.map((p) => (
          <div key={p} className="flex items-center gap-2 px-2 py-1 text-[12px]">
            <span className="selectable flex-1 truncate font-mono">{p}</span>
            <button className="text-zinc-400 hover:text-red-500" onClick={() => setPaths(paths.filter((x) => x !== p))}>
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        ))}
        {!paths.length && <div className="p-3 text-center text-[12px] text-zinc-400">Додайте файли або виберіть їх у лівій панелі</div>}
      </div>
      <div className="mt-3 flex gap-6">
        <Checkbox checked={sha} onChange={setSha}>SHA-256</Checkbox>
        <Checkbox checked={md5} onChange={setMd5}>MD5</Checkbox>
      </div>
      <div className="mt-3">
        <Field
          label="Очікуваний хеш (необов'язково)"
          hint="Можна вставити рядок з SHA256SUMS. Якщо поруч з файлом лежить .sha256 / .md5 / SHA256SUMS — його буде знайдено автоматично."
        >
          <input className="input font-mono text-[12px]" value={expected} onChange={(e) => setExpected(e.target.value)} placeholder="e3b0c442…" spellCheck={false} />
        </Field>
      </div>

      {task && !results && (
        <div className="mt-4">
          <ProgressBar value={task.progress} state={task.state} />
          <div className="mt-1 text-[12px] text-zinc-500">{task.error?.message ?? task.message}</div>
        </div>
      )}

      {results && (
        <div className="mt-4 space-y-2">
          {results.map((r) => (
            <div
              key={r.path}
              className={clsx(
                "rounded-lg border p-3",
                r.matches === true && "border-emerald-500/50 bg-emerald-500/5",
                r.matches === false && "border-red-500/60 bg-red-500/5",
                r.matches == null && "border-zinc-200 dark:border-zinc-800",
              )}
            >
              <div className="mb-1.5 flex items-center gap-2">
                {r.matches === true && <CheckCircle2 className="h-4 w-4 text-emerald-500" />}
                {r.matches === false && <XCircle className="h-4 w-4 text-red-500" />}
                <span className="font-medium">{baseName(r.path)}</span>
                <span className="text-[12px] text-zinc-500">{bytes(r.size)}</span>
                {r.matches != null && (
                  <span className={clsx("ml-auto text-[12px] font-medium", r.matches ? "text-emerald-600" : "text-red-600")}>
                    {r.matches ? "збігається" : "НЕ збігається"} ({r.expectedSource})
                  </span>
                )}
              </div>
              {(
                [
                  ["SHA-256", r.sha256],
                  ["MD5", r.md5],
                ] as const
              ).map(
                ([k, v]) =>
                  v && (
                    <div key={k} className="flex items-center gap-2 text-[12px]">
                      <span className="w-14 text-zinc-500">{k}</span>
                      <code className="selectable flex-1 break-all font-mono">{v}</code>
                      <CopyButton text={v} />
                    </div>
                  ),
              )}
              {r.matches === false && r.expected && (
                <div className="mt-1 flex gap-2 text-[12px] text-red-600">
                  <span className="w-14">очік.</span>
                  <code className="selectable break-all font-mono">{r.expected}</code>
                </div>
              )}
            </div>
          ))}
        </div>
      )}
    </Modal>
  );
}

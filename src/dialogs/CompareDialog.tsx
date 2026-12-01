import { save } from "@tauri-apps/plugin-dialog";
import clsx from "clsx";
import { FolderSearch, GitCompareArrows } from "lucide-react";
import { useMemo, useState } from "react";
import { Button, Checkbox, Field, Modal, ProgressBar } from "../components/ui";
import { api, type CompareResult, type DiffItem } from "../lib/api";
import { pickImage } from "../lib/actions";
import { bytes } from "../lib/format";
import { useStore } from "../store";

const CH = {
  added: { sign: "+", cls: "text-emerald-600 dark:text-emerald-400", text: "додано" },
  removed: { sign: "−", cls: "text-red-600 dark:text-red-400", text: "зникло" },
  changed: { sign: "~", cls: "text-amber-600 dark:text-amber-400", text: "змінено" },
  retyped: { sign: "!", cls: "text-violet-600 dark:text-violet-400", text: "змінено тип" },
};

function report(r: CompareResult): string {
  const lines = [
    `IsoForge — порівняння образів`,
    `A: ${r.a.path} (${r.a.label})`,
    `B: ${r.b.path} (${r.b.label})`,
    `Режим: ${r.deep ? "за вмістом (SHA-256)" : "за розміром"}`,
    `Додано: ${r.diff.added}, зникло: ${r.diff.removed}, змінено: ${r.diff.changed}, без змін: ${r.diff.unchanged}`,
    "",
  ];
  for (const i of r.diff.items) lines.push(`${CH[i.change].sign} ${i.path}${i.detail ? `  (${i.detail})` : ""}`);
  return lines.join("\n") + "\n";
}

export function CompareDialog({ a: a0, b: b0 }: { a?: string; b?: string }) {
  const tasks = useStore((s) => s.tasks);
  const { set, fail, toast } = useStore.getState();
  const [a, setA] = useState(a0 ?? "");
  const [b, setB] = useState(b0 ?? "");
  const [deep, setDeep] = useState(false);
  const [filter, setFilter] = useState<"all" | DiffItem["change"]>("all");
  const [taskId, setTaskId] = useState<number | null>(null);
  const task = taskId != null ? tasks[taskId] : null;
  const result: CompareResult | null = task?.state === "done" ? task.result : null;
  const running = task && (task.state === "running" || task.state === "queued");

  const items = useMemo(() => {
    const all = result?.diff.items ?? [];
    return filter === "all" ? all : all.filter((i) => i.change === filter || (filter === "changed" && i.change === "retyped"));
  }, [result, filter]);

  const start = async () => {
    try {
      setTaskId(await api.compareStart(a, b, deep));
    } catch (e) {
      fail(e);
    }
  };

  const exportReport = async () => {
    if (!result) return;
    const p = await save({ title: "Зберегти звіт", defaultPath: "compare-report.txt", filters: [{ name: "Текст", extensions: ["txt"] }] });
    if (!p) return;
    try {
      await api.saveTextFile(p, report(result));
      toast("success", "Звіт збережено");
    } catch (e) {
      fail(e);
    }
  };

  const pickInto = async (setter: (v: string) => void) => {
    const p = await pickImage("Виберіть образ");
    if (p) setter(p);
  };

  return (
    <Modal
      title="Порівняння образів"
      icon={<GitCompareArrows className="h-5 w-5" />}
      onClose={() => set({ dialog: null })}
      width="max-w-4xl"
      footer={
        <>
          {result && <Button onClick={() => void exportReport()}>Зберегти звіт…</Button>}
          <Button onClick={() => set({ dialog: null })}>Закрити</Button>
          {running ? (
            <Button variant="danger" onClick={() => void api.taskCancel(task!.id)}>
              Зупинити
            </Button>
          ) : (
            <Button variant="primary" disabled={!a || !b} onClick={() => void start()}>
              Порівняти
            </Button>
          )}
        </>
      }
    >
      <div className="grid grid-cols-2 gap-3">
        {(
          [
            ["Образ A (було)", a, setA],
            ["Образ B (стало)", b, setB],
          ] as const
        ).map(([label, v, setter]) => (
          <Field key={label} label={label}>
            <div className="flex gap-1.5">
              <input className="input font-mono text-[12px]" value={v} onChange={(e) => setter(e.target.value)} spellCheck={false} />
              <Button icon={<FolderSearch className="h-4 w-4" />} onClick={() => void pickInto(setter)} />
            </div>
          </Field>
        ))}
      </div>
      <div className="mt-3">
        <Checkbox checked={deep} onChange={setDeep}>
          Порівнювати вміст файлів однакового розміру (SHA-256, повільніше)
        </Checkbox>
      </div>

      {task && !result && (
        <div className="mt-4">
          <ProgressBar value={task.progress} state={task.state} />
          <div className="mt-1 text-[12px] text-zinc-500">{task.error?.message ?? task.message}</div>
        </div>
      )}

      {result && (
        <div className="mt-4">
          {result.note && <div className="mb-2 text-[12px] text-amber-600">{result.note}</div>}
          <div className="mb-3 flex gap-1.5">
            {(
              [
                ["all", `Усі (${result.diff.items.length})`],
                ["added", `Додано (${result.diff.added})`],
                ["removed", `Зникло (${result.diff.removed})`],
                ["changed", `Змінено (${result.diff.changed})`],
              ] as const
            ).map(([k, label]) => (
              <button
                key={k}
                onClick={() => setFilter(k)}
                className={clsx(
                  "rounded-md px-2.5 py-1 text-[12px] font-medium",
                  filter === k ? "bg-accent-600 text-white" : "bg-zinc-100 text-zinc-600 hover:bg-zinc-200 dark:bg-zinc-800 dark:text-zinc-300",
                )}
              >
                {label}
              </button>
            ))}
            <span className="ml-auto self-center text-[12px] text-zinc-500">без змін: {result.diff.unchanged}</span>
          </div>
          <div className="max-h-[45vh] overflow-auto rounded-md border border-zinc-200 dark:border-zinc-800">
            {items.map((i) => (
              <div key={i.path} className="grid grid-cols-[18px_minmax(0,1fr)_90px_90px_minmax(0,200px)] items-center gap-2 border-b border-zinc-100 px-2 py-1 text-[12px] dark:border-zinc-800/60">
                <span className={clsx("font-mono font-bold", CH[i.change].cls)}>{CH[i.change].sign}</span>
                <span className="selectable truncate font-mono" title={i.path}>
                  {i.path}
                  {i.isDir ? "/" : ""}
                </span>
                <span className="text-right tabular-nums text-zinc-500">{i.sizeA != null && !i.isDir ? bytes(i.sizeA) : ""}</span>
                <span className="text-right tabular-nums text-zinc-500">{i.sizeB != null && !i.isDir ? bytes(i.sizeB) : ""}</span>
                <span className="truncate text-zinc-500">{i.detail}</span>
              </div>
            ))}
            {!items.length && <div className="p-6 text-center text-zinc-400">Відмінностей не знайдено</div>}
          </div>
        </div>
      )}
    </Modal>
  );
}

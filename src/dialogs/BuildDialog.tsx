import { save } from "@tauri-apps/plugin-dialog";
import { ChevronDown, ChevronRight, FolderSearch, Hammer, ScanSearch } from "lucide-react";
import { useEffect, useState } from "react";
import { Button, CheckList, Checkbox, CopyButton, Field, Modal, ProgressBar } from "../components/ui";
import { api, type BuildOptions, type BuildPlan, type BuildResult, type IsoFormat } from "../lib/api";
import { baseName, bytes, dirName, joinPath } from "../lib/format";
import { useStore } from "../store";

export function BuildDialog() {
  const session = useStore((s) => s.session)!;
  const fsDir = useStore((s) => s.fsListing?.path);
  const tasks = useStore((s) => s.tasks);
  const { set, fail } = useStore.getState();

  const defaultName = () => {
    if (session.basePath) {
      const n = baseName(session.basePath).replace(/\.[^.]+$/, "");
      return joinPath(dirName(session.basePath), `${n}-edited.iso`);
    }
    return joinPath(fsDir ?? "/", `${(session.volumeId || "image").replace(/[^\w.-]+/g, "_")}.iso`);
  };
  const [output, setOutput] = useState(defaultName);
  const [volumeId, setVolumeId] = useState(session.volumeId);
  const [keepBoot, setKeepBoot] = useState(true);
  const [format, setFormat] = useState<IsoFormat>("auto");
  const [writeSidecar, setWriteSidecar] = useState(true);
  const [efiNoPrompt, setEfiNoPrompt] = useState(false);
  const opts: BuildOptions = { output, volumeId, keepBoot, format, writeSidecar, efiNoPrompt };
  const [plan, setPlan] = useState<BuildPlan | null>(null);
  const [checking, setChecking] = useState(false);
  const [showOps, setShowOps] = useState(false);
  const [taskId, setTaskId] = useState<number | null>(null);
  const task = taskId != null ? tasks[taskId] : null;

  useEffect(() => {
    const t = setTimeout(async () => {
      setChecking(true);
      try {
        setPlan(await api.buildPlan({ output, volumeId, keepBoot, format, writeSidecar, efiNoPrompt }));
      } catch (e) {
        fail(e);
      } finally {
        setChecking(false);
      }
    }, 250);
    return () => clearTimeout(t);
  }, [output, volumeId, keepBoot, format, writeSidecar, efiNoPrompt, fail]);

  const pick = async () => {
    const p = await save({ title: "Зберегти ISO як", defaultPath: output, filters: [{ name: "ISO", extensions: ["iso"] }] });
    if (p) setOutput(p.toLowerCase().endsWith(".iso") ? p : `${p}.iso`);
  };

  const start = async () => {
    try {
      const id = await api.buildStart(opts);
      setTaskId(id);
      set({ bottomOpen: true, bottomTab: "tasks", session: { ...session, volumeId } });
    } catch (e) {
      fail(e);
    }
  };

  const running = task && (task.state === "running" || task.state === "queued");
  const result: BuildResult | null = task?.state === "done" ? task.result : null;
  const fsText = plan?.format === "udf" ? "ISO 9660 + UDF" : "ISO 9660 + RR";
  const modeText =
    plan?.format === "udf"
      ? plan.mode === "new"
        ? `новий, ${fsText}`
        : `перезбірка, ${fsText}`
      : plan?.mode === "edit"
        ? `редагування, ${fsText}`
        : plan?.mode === "repack"
          ? `перепакування, ${fsText}`
          : `новий, ${fsText}`;
  const bootable = !!(plan?.boot.bios || plan?.boot.efi);

  return (
    <Modal
      title="Зберегти як ISO"
      icon={<Hammer className="h-5 w-5" />}
      onClose={() => set({ dialog: null })}
      width="max-w-3xl"
      footer={
        <>
          {task?.state === "done" ? (
            <>
              <Button onClick={() => set({ dialog: { kind: "hash", paths: [output] } })}>Перевірити хеш</Button>
              <Button variant="primary" onClick={() => set({ dialog: null })}>
                Готово
              </Button>
            </>
          ) : (
            <>
              <Button onClick={() => set({ dialog: null })}>{running ? "Сховати" : "Скасувати"}</Button>
              {running ? (
                <Button variant="danger" onClick={() => void api.taskCancel(task!.id)}>
                  Зупинити
                </Button>
              ) : (
                <Button variant="primary" icon={<Hammer className="h-4 w-4" />} disabled={!plan?.canProceed || checking} onClick={() => void start()}>
                  Зібрати ISO
                </Button>
              )}
            </>
          )}
        </>
      }
    >
      <div className="grid grid-cols-[1fr_220px] gap-3">
        <Field label="Файл ISO">
          <div className="flex gap-1.5">
            <input className="input font-mono text-[12px]" value={output} onChange={(e) => setOutput(e.target.value)} spellCheck={false} />
            <Button icon={<FolderSearch className="h-4 w-4" />} onClick={() => void pick()} />
          </div>
        </Field>
        <Field label="Мітка тому">
          <input className="input" value={volumeId} maxLength={32} onChange={(e) => setVolumeId(e.target.value)} />
        </Field>
      </div>
      <div className="mt-3 grid grid-cols-[220px_1fr] items-start gap-3">
        <Field label="Файлова система">
          <select className="input" value={format} onChange={(e) => setFormat(e.target.value as IsoFormat)}>
            <option value="auto">Авто{plan ? ` (${plan.format === "udf" ? "UDF" : "ISO 9660"})` : ""}</option>
            <option value="iso">ISO 9660 + Joliet + Rock Ridge (xorriso)</option>
            <option value="udf">ISO 9660 + Joliet + UDF (Windows, &gt; 4 ГБ)</option>
          </select>
        </Field>
        <div className="space-y-1.5 pt-5">
          {(session.iso?.hasElTorito || bootable) && (
            <Checkbox checked={keepBoot} onChange={setKeepBoot}>
              {plan?.format === "udf"
                ? "Завантажувальний образ (El Torito BIOS + UEFI за вмістом образу)"
                : "Зберегти завантажувальні записи (El Torito, гібридний MBR/GPT)"}
            </Checkbox>
          )}
          {plan?.format === "udf" && plan.boot.layout === "windows" && keepBoot && (
            <Checkbox checked={efiNoPrompt} onChange={setEfiNoPrompt}>
              UEFI без «Press any key to boot from CD» (efisys_noprompt.bin)
            </Checkbox>
          )}
          <Checkbox checked={writeSidecar} onChange={setWriteSidecar}>
            Зберегти SHA-256 поруч (файл .sha256)
          </Checkbox>
        </div>
      </div>

      {task && (
        <div className="mt-4 rounded-lg border border-zinc-200 p-3 dark:border-zinc-800">
          <div className="mb-1.5 flex justify-between text-[12px]">
            <span className="font-medium">{task.title}</span>
            <span className="text-zinc-500">{task.progress != null ? `${Math.round(task.progress * 100)}%` : ""}</span>
          </div>
          <ProgressBar value={task.progress} state={task.state} />
          <div className="selectable mt-1.5 text-[12px] text-zinc-500">
            {result ? `Збережено ${result.path} (${bytes(result.size)}, ${result.tool})` : task.error ? `${task.error.message}` : task.message}
          </div>
          {result?.sha256 && (
            <div className="mt-2 flex items-center gap-2 rounded-md bg-emerald-500/10 px-2 py-1.5 text-[12px]">
              <span className="font-semibold text-emerald-700 dark:text-emerald-400">SHA-256</span>
              <code className="selectable min-w-0 flex-1 truncate font-mono text-[11.5px]" title={result.sha256}>
                {result.sha256}
              </code>
              <CopyButton text={result.sha256} />
            </div>
          )}
          {result?.sidecar && <div className="selectable mt-1 text-[11.5px] text-zinc-500">Хеш записано у {result.sidecar}</div>}
        </div>
      )}

      <div className="mt-4">
        <div className="mb-2 flex items-center gap-2">
          <ScanSearch className="h-4 w-4 text-accent-600" />
          <h3 className="text-[13px] font-semibold">Попередній перегляд (dry-run)</h3>
          {checking && <span className="text-[12px] text-zinc-400">перевірка…</span>}
        </div>
        {plan && (
          <>
            <div className="mb-3 grid grid-cols-4 gap-2 text-center">
              {[
                ["Режим", modeText],
                ["Файлів", String(plan.summary.liveFiles)],
                ["Оцінка розміру", bytes(plan.estimatedSize)],
                ["Вільно", bytes(plan.freeSpace)],
              ].map(([k, v]) => (
                <div key={k} className="rounded-lg bg-zinc-100 px-2 py-2 dark:bg-zinc-800/60">
                  <div className="text-[11px] text-zinc-500">{k}</div>
                  <div className="truncate text-[13px] font-semibold">{v}</div>
                </div>
              ))}
            </div>
            <div className="mb-3 flex flex-wrap gap-3 text-[12px]">
              <span className="text-emerald-600">+{plan.summary.addedFiles} файлів, +{plan.summary.addedDirs} папок</span>
              <span className="text-red-600">−{plan.summary.deleted} видалено</span>
              <span className="text-amber-600">~{plan.summary.renamed} перейменовано, {plan.summary.replaced} замінено</span>
            </div>
            <CheckList checks={plan.checks} />
            {plan.opsPreview.length > 0 && (
              <div className="mt-3">
                <button className="flex items-center gap-1 text-[12px] font-medium text-zinc-600 dark:text-zinc-300" onClick={() => setShowOps(!showOps)}>
                  {showOps ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
                  Операції редагування ({plan.opsPreview.length}
                  {plan.opsPreview.length >= 300 ? "+" : ""})
                </button>
                {showOps && (
                  <pre className="selectable mt-1 max-h-48 overflow-auto rounded-md bg-zinc-100 p-2 font-mono text-[11.5px] dark:bg-zinc-950">
                    {plan.opsPreview.join("\n")}
                  </pre>
                )}
              </div>
            )}
          </>
        )}
      </div>
    </Modal>
  );
}

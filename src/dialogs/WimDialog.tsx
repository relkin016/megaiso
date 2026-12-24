import { open, save } from "@tauri-apps/plugin-dialog";
import clsx from "clsx";
import { ArrowDown, ArrowUp, FilePlus2, FolderSearch, Layers, Trash2 } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button, Checkbox, Field, Modal, ProgressBar, Tag } from "../components/ui";
import { api, errorOf, type WimFormat, type WimImage, type WimInfo } from "../lib/api";
import { baseName, bytes, dirName, joinPath } from "../lib/format";
import { useStore } from "../store";

interface Row {
  key: string;
  source: string;
  image: WimImage;
  selected: boolean;
  name: string;
}

const FORMATS: { id: WimFormat; title: string; hint: string }[] = [
  { id: "esd", title: "ESD (LZMS solid)", hint: "найменший розмір; для встановлення Windows" },
  { id: "wimMax", title: "WIM (LZX)", hint: "сумісний з DISM /Mount-Image" },
  { id: "wimFast", title: "WIM (XPRESS)", hint: "швидке стиснення" },
  { id: "wimNone", title: "WIM без стиснення", hint: "найшвидше, найбільший розмір" },
];

const extOf = (f: WimFormat) => (f === "esd" ? "esd" : "wim");
const archShort = (a: string) => ({ x86: "x86", x86_64: "x64", arm64: "ARM64", arm: "ARM", ia64: "IA64" })[a.toLowerCase()] ?? a;

function withExt(path: string, ext: string) {
  return /\.(wim|esd|swm)$/i.test(path) ? path.replace(/\.(wim|esd|swm)$/i, `.${ext}`) : `${path}.${ext}`;
}

export function WimDialog({ sources: initial, replace }: { sources?: string[]; replace?: { nodeId: number; name: string } }) {
  const tasks = useStore((s) => s.tasks);
  const { set, fail, toast, refreshImage, refreshFs } = useStore.getState();
  const [infos, setInfos] = useState<WimInfo[]>([]);
  const [rows, setRows] = useState<Row[]>([]);
  const [loading, setLoading] = useState(false);
  const [format, setFormat] = useState<WimFormat>("esd");
  const [output, setOutput] = useState("");
  const [check, setCheck] = useState(false);
  const [taskId, setTaskId] = useState<number | null>(null);
  const [replaced, setReplaced] = useState(false);
  const task = taskId != null ? tasks[taskId] : null;
  const running = task && (task.state === "running" || task.state === "queued");

  const addSources = async (paths: string[]) => {
    const fresh = paths.filter((p) => !infos.some((i) => i.path === p));
    if (!fresh.length) return;
    setLoading(true);
    const loaded: WimInfo[] = [];
    for (const p of fresh) {
      try {
        loaded.push(await api.wimInfo(p));
      } catch (e) {
        fail(e, baseName(p));
      }
    }
    setLoading(false);
    if (!loaded.length) return;
    const all = [...infos, ...loaded];
    setInfos(all);
    const newRows: Row[] = [
      ...rows,
      ...loaded.flatMap((i) =>
        i.images.map((im) => ({ key: `${i.path}#${im.index}`, source: i.path, image: im, selected: true, name: im.name })),
      ),
    ];
    // Однакові імена з різних файлів (x86 + x64) — додаємо архітектуру.
    try {
      const names = await api.wimDefaultNames(newRows.map((r) => [r.image.name, r.image.architecture] as [string, string]));
      newRows.forEach((r, i) => {
        if (r.name === r.image.name) r.name = names[i];
      });
    } catch {
      /* залишаємо як є */
    }
    setRows(newRows);
    if (!output) {
      const first = all[0];
      const solid = first.solid || first.compression.toUpperCase() === "LZMS";
      const f: WimFormat = replace ? (solid ? "esd" : "wimMax") : solid ? "wimMax" : "esd";
      setFormat(f);
      const dir = replace ? joinPath(dirName(first.path), "out") : dirName(first.path);
      const stem = replace ? replace.name.replace(/\.[^.]+$/, "") : `${baseName(first.path).replace(/\.[^.]+$/, "")}-${all.length > 1 ? "merged" : "new"}`;
      setOutput(joinPath(dir, `${stem}.${extOf(f)}`));
    }
  };

  useEffect(() => {
    if (initial?.length) void addSources(initial);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Після збірки — замінюємо файл у відкритому образі.
  useEffect(() => {
    if (task?.state === "done" && replace && !replaced && task.result?.path) {
      setReplaced(true);
      void (async () => {
        try {
          await api.sessionReplaceFile(replace.nodeId, task.result.path);
          await refreshImage();
          toast("success", `${replace.name} → ${baseName(task.result.path)}: замінено в образі`);
        } catch (e) {
          fail(e, "Не вдалося замінити файл в образі");
        }
      })();
    }
    if (task?.state === "done" && !replace) void refreshFs();
  }, [task?.state, replace, replaced, task?.result, refreshImage, refreshFs, toast, fail]);

  const selected = rows.filter((r) => r.selected);
  const total = selected.reduce((a, r) => a + r.image.totalBytes, 0);
  const archs = useMemo(() => [...new Set(selected.map((r) => archShort(r.image.architecture)).filter(Boolean))], [selected]);
  const dupName = useMemo(() => {
    const seen = new Set<string>();
    for (const r of selected) {
      const k = r.name.trim().toLowerCase();
      if (seen.has(k)) return r.name;
      seen.add(k);
    }
    return null;
  }, [selected]);

  const move = (i: number, d: number) => {
    const j = i + d;
    if (j < 0 || j >= rows.length) return;
    const r = [...rows];
    [r[i], r[j]] = [r[j], r[i]];
    setRows(r);
  };
  const patch = (key: string, p: Partial<Row>) => setRows(rows.map((r) => (r.key === key ? { ...r, ...p } : r)));
  const removeSource = (path: string) => {
    setInfos(infos.filter((i) => i.path !== path));
    setRows(rows.filter((r) => r.source !== path));
  };

  const pickSources = async () => {
    const p = await open({ title: "Додати WIM / ESD", multiple: true, filters: [{ name: "WIM / ESD", extensions: ["wim", "esd", "swm"] }] });
    const list = Array.isArray(p) ? p : typeof p === "string" ? [p] : [];
    if (list.length) await addSources(list);
  };
  const pickOutput = async () => {
    const ext = extOf(format);
    const p = await save({ title: "Зберегти як", defaultPath: output, filters: [{ name: ext.toUpperCase(), extensions: [ext] }] });
    if (p) setOutput(withExt(p, ext));
  };
  const changeFormat = (f: WimFormat) => {
    setFormat(f);
    if (output) setOutput(withExt(output, extOf(f)));
  };

  const start = async () => {
    try {
      const id = await api.wimCompose({
        items: selected.map((r) => ({
          source: r.source,
          index: r.image.index,
          name: r.name.trim() === r.image.name ? "" : r.name.trim(),
          description: r.name.trim() === r.image.name ? "" : r.name.trim(),
          totalBytes: r.image.totalBytes,
        })),
        output,
        format,
        check,
      });
      setTaskId(id);
      set({ bottomOpen: true, bottomTab: "tasks" });
    } catch (e) {
      fail(e);
    }
  };

  const blocked = !selected.length || !output.trim() || !!dupName || selected.some((r) => !r.name.trim());
  const mixed = archs.length > 1;

  return (
    <Modal
      title={replace ? `Редакції ${replace.name}` : "WIM / ESD: редакції Windows"}
      icon={<Layers className="h-5 w-5" />}
      onClose={() => set({ dialog: null })}
      width="max-w-4xl"
      footer={
        task?.state === "done" ? (
          <Button variant="primary" onClick={() => set({ dialog: null })}>
            Готово
          </Button>
        ) : (
          <>
            <Button onClick={() => set({ dialog: null })}>{running ? "Сховати" : "Скасувати"}</Button>
            {running ? (
              <Button variant="danger" onClick={() => void api.taskCancel(task!.id)}>
                Зупинити
              </Button>
            ) : (
              <Button variant="primary" icon={<Layers className="h-4 w-4" />} disabled={blocked} onClick={() => void start()}>
                {replace ? "Зібрати й замінити в образі" : "Зібрати"}
              </Button>
            )}
          </>
        )
      }
    >
      <div className="mb-2 flex items-center gap-2">
        <h3 className="flex-1 text-[13px] font-semibold">Джерела</h3>
        <Button icon={<FilePlus2 className="h-4 w-4" />} onClick={() => void pickSources()} disabled={!!running}>
          Додати WIM / ESD
        </Button>
      </div>
      {infos.length === 0 && (
        <div className="rounded-lg border border-dashed border-zinc-300 p-4 text-center text-[12.5px] text-zinc-500 dark:border-zinc-700">
          {loading ? "Читання…" : "Додайте install.wim / install.esd. Кілька файлів (наприклад, x86 і x64) можна об'єднати в один."}
        </div>
      )}
      <div className="space-y-1">
        {infos.map((i) => (
          <div key={i.path} className="flex items-center gap-2 rounded-md bg-zinc-100 px-2 py-1 text-[12px] dark:bg-zinc-800/60">
            <span className="selectable min-w-0 flex-1 truncate font-mono" title={i.path}>
              {i.path}
            </span>
            <Tag>{i.solid ? "ESD" : "WIM"}</Tag>
            <Tag>{i.compression}</Tag>
            <span className="text-zinc-500">{bytes(i.size)}</span>
            {!replace && (
              <button className="text-zinc-400 hover:text-red-600" title="Прибрати" onClick={() => removeSource(i.path)}>
                <Trash2 className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
        ))}
      </div>

      {rows.length > 0 && (
        <div className="mt-4">
          <div className="mb-1.5 flex items-center gap-3 text-[12px]">
            <h3 className="flex-1 text-[13px] font-semibold">Редакції у новому файлі (порядок = індекси 1, 2, 3…)</h3>
            <button className="text-accent-700 hover:underline dark:text-accent-300" onClick={() => setRows(rows.map((r) => ({ ...r, selected: true })))}>
              усі
            </button>
            <button className="text-accent-700 hover:underline dark:text-accent-300" onClick={() => setRows(rows.map((r) => ({ ...r, selected: false })))}>
              жодної
            </button>
          </div>
          <div className="max-h-72 overflow-auto rounded-lg border border-zinc-200 dark:border-zinc-800">
            <table className="w-full text-[12.5px]">
              <thead className="sticky top-0 bg-zinc-50 text-left text-[11px] uppercase text-zinc-500 dark:bg-zinc-900">
                <tr>
                  <th className="w-8 px-2 py-1.5" />
                  <th className="px-2 py-1.5">Ім'я в новому файлі</th>
                  <th className="px-2 py-1.5">Редакція</th>
                  <th className="px-2 py-1.5">Арх.</th>
                  <th className="px-2 py-1.5">Збірка</th>
                  <th className="px-2 py-1.5 text-right">Розмір</th>
                  <th className="px-2 py-1.5">Джерело</th>
                  <th className="w-14" />
                </tr>
              </thead>
              <tbody>
                {rows.map((r, i) => (
                  <tr key={r.key} className={clsx("border-t border-zinc-100 dark:border-zinc-800", !r.selected && "opacity-45")}>
                    <td className="px-2 py-1">
                      <input type="checkbox" className="h-4 w-4 accent-accent-600" checked={r.selected} onChange={(e) => patch(r.key, { selected: e.target.checked })} />
                    </td>
                    <td className="px-2 py-1">
                      <input
                        className={clsx("input h-7 py-0 text-[12.5px]", r.selected && dupName?.toLowerCase() === r.name.trim().toLowerCase() && "!border-red-500")}
                        value={r.name}
                        onChange={(e) => patch(r.key, { name: e.target.value })}
                        disabled={!r.selected}
                      />
                    </td>
                    <td className="px-2 py-1 text-zinc-500">{r.image.editionId || "—"}</td>
                    <td className="px-2 py-1">{archShort(r.image.architecture) || "—"}</td>
                    <td className="px-2 py-1 text-zinc-500">{r.image.version || "—"}</td>
                    <td className="px-2 py-1 text-right text-zinc-500">{bytes(r.image.totalBytes)}</td>
                    <td className="max-w-[140px] truncate px-2 py-1 text-zinc-500" title={r.source}>
                      {baseName(r.source)} #{r.image.index}
                    </td>
                    <td className="px-1 py-1">
                      <div className="flex">
                        <button className="rounded p-0.5 hover:bg-zinc-200 disabled:opacity-30 dark:hover:bg-zinc-700" disabled={i === 0} onClick={() => move(i, -1)} title="Вище">
                          <ArrowUp className="h-3.5 w-3.5" />
                        </button>
                        <button
                          className="rounded p-0.5 hover:bg-zinc-200 disabled:opacity-30 dark:hover:bg-zinc-700"
                          disabled={i === rows.length - 1}
                          onClick={() => move(i, 1)}
                          title="Нижче"
                        >
                          <ArrowDown className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <div className="mt-1.5 flex flex-wrap gap-3 text-[12px] text-zinc-500">
            <span>
              Вибрано {selected.length} з {rows.length} ({bytes(total)} у розпакованому вигляді)
            </span>
            {rows.length - selected.length > 0 && <span className="text-red-600">−{rows.length - selected.length} буде видалено</span>}
            {archs.length > 0 && <span>Архітектури: {archs.join(" + ")}</span>}
            {dupName && <span className="text-red-600">Ім'я «{dupName}» повторюється</span>}
          </div>
          {mixed && (
            <p className="mt-1 text-[12px] text-amber-600">
              Редакції різних архітектур в одному файлі: інсталятор показує їх у списку вибору, але завантажувальне середовище (boot.wim) має відповідати
              архітектурі комп'ютера.
            </p>
          )}
        </div>
      )}

      <div className="mt-4 grid grid-cols-[1fr_220px] gap-3">
        <Field label="Файл результату">
          <div className="flex gap-1.5">
            <input className="input font-mono text-[12px]" value={output} onChange={(e) => setOutput(e.target.value)} spellCheck={false} />
            <Button icon={<FolderSearch className="h-4 w-4" />} onClick={() => void pickOutput()} />
          </div>
        </Field>
        <Field label="Формат" hint={FORMATS.find((f) => f.id === format)?.hint}>
          <select className="input" value={format} onChange={(e) => changeFormat(e.target.value as WimFormat)}>
            {FORMATS.map((f) => (
              <option key={f.id} value={f.id}>
                {f.title}
              </option>
            ))}
          </select>
        </Field>
      </div>
      <div className="mt-2">
        <Checkbox checked={check} onChange={setCheck}>
          Додати таблицю цілісності (--check)
        </Checkbox>
      </div>
      {replace && (
        <p className="mt-2 text-[12px] text-zinc-500">
          Після збірки {replace.name} у відкритому образі буде замінено на {baseName(output) || "результат"}. Зміни потрапляють в ISO під час «Зберегти ISO».
        </p>
      )}

      {task && (
        <div className="mt-4 rounded-lg border border-zinc-200 p-3 dark:border-zinc-800">
          <div className="mb-1.5 flex justify-between text-[12px]">
            <span className="font-medium">{task.title}</span>
            <span className="text-zinc-500">{task.progress != null ? `${Math.round(task.progress * 100)}%` : ""}</span>
          </div>
          <ProgressBar value={task.progress} state={task.state} />
          <div className="selectable mt-1.5 text-[12px] text-zinc-500">
            {task.state === "done" && task.result
              ? `Збережено ${task.result.path} (${bytes(task.result.size)}, ${task.result.images?.length ?? 0} редакцій)`
              : task.error
                ? errorOf(task.error).message
                : task.message}
          </div>
        </div>
      )}
    </Modal>
  );
}

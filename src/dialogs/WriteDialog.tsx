import { save } from "@tauri-apps/plugin-dialog";
import clsx from "clsx";
import {
  AlertOctagon,
  ArrowLeft,
  FolderSearch,
  HardDrive,
  Layers,
  Lock,
  RefreshCw,
  ShieldAlert,
  Usb,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { Button, CheckList, Checkbox, CopyButton, Field, Modal, ProgressBar, Tag } from "../components/ui";
import { pickImage } from "../lib/actions";
import { api, type Assessment, type BlockDevice, type DevicesView, type FsKind, type WriteMode, type WritePlan, type WriteRequest } from "../lib/api";
import { baseName, bytes } from "../lib/format";
import { useStore } from "../store";

const MODES: { id: WriteMode; title: string; desc: string; icon: typeof Usb; recommended?: boolean }[] = [
  { id: "rawDisk", title: "Весь диск (USB)", desc: "Побайтовий запис образу на флешку. Усі розділи буде знищено.", icon: Usb },
  {
    id: "extractBoot",
    title: "Розділ: розпакувати + GRUB",
    desc: "Форматування розділу, розпакування ISO і готове меню GRUB2 для мультизавантаження.",
    icon: Layers,
    recommended: true,
  },
  { id: "rawPartition", title: "Розділ: побайтово (Raw)", desc: "Образ записується в розділ як є; GRUB може завантажити його як iso9660.", icon: HardDrive },
];

function DeviceRow({
  dev,
  a,
  selectable,
  selected,
  onSelect,
  indent,
}: {
  dev: BlockDevice;
  a?: Assessment;
  selectable: boolean;
  selected: boolean;
  onSelect: () => void;
  indent?: boolean;
}) {
  const blocked = !a || a.blockers.length > 0;
  const disabled = !selectable || blocked;
  return (
    <button
      disabled={disabled}
      onClick={onSelect}
      className={clsx(
        "flex w-full items-center gap-2.5 rounded-md px-2.5 py-1.5 text-left transition",
        indent && "pl-8",
        selected ? "bg-accent-500/15 ring-1 ring-accent-500" : !disabled && "hover:bg-zinc-100 dark:hover:bg-zinc-800",
        disabled && "cursor-not-allowed",
        blocked && "opacity-55",
        !selectable && !blocked && "opacity-70",
      )}
      title={a?.blockers.join("\n") || a?.warnings.join("\n") || dev.path}
    >
      {blocked ? (
        <Lock className="h-4 w-4 shrink-0 text-red-500" />
      ) : dev.kind === "disk" ? (
        dev.removable ? <Usb className="h-4 w-4 shrink-0 text-accent-600" /> : <HardDrive className="h-4 w-4 shrink-0 text-zinc-500" />
      ) : (
        <Layers className="h-4 w-4 shrink-0 text-zinc-400" />
      )}
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          <span className="font-mono text-[12.5px] font-semibold">{dev.kind === "disk" ? dev.name : dev.driveLetter ? `${dev.driveLetter}: (${dev.name})` : dev.name}</span>
          <span className="text-[12px] font-medium tabular-nums">{bytes(dev.size)}</span>
          {dev.kind === "disk" && <span className="truncate text-[12px] text-zinc-500">{`${dev.vendor} ${dev.model}`.trim()}</span>}
          {dev.kind === "part" && dev.label && <Tag>{dev.label}</Tag>}
          {dev.fstype && <span className="text-[11.5px] text-zinc-500">{dev.fstype}</span>}
          {dev.kind === "disk" && dev.transport && <Tag tone={dev.removable ? "accent" : "zinc"}>{dev.transport.toUpperCase()}</Tag>}
          {a?.system && <Tag tone="red">системний</Tag>}
        </div>
        {(dev.mountpoints.length > 0 || blocked) && (
          <div className="truncate text-[11.5px] text-zinc-500">
            {blocked ? <span className="text-red-600 dark:text-red-400">{a?.blockers[0]}</span> : `змонтовано: ${dev.mountpoints.join(", ")}`}
          </div>
        )}
      </div>
    </button>
  );
}

export function WriteDialog({ image: image0 }: { image?: string }) {
  const tasks = useStore((s) => s.tasks);
  const { set, fail, toast } = useStore.getState();
  const [image, setImage] = useState(image0 ?? "");
  const [mode, setMode] = useState<WriteMode>("rawDisk");
  const [devices, setDevices] = useState<DevicesView | null>(null);
  const [loadingDevices, setLoadingDevices] = useState(false);
  const [target, setTarget] = useState<string | null>(null);
  const [showSystem, setShowSystem] = useState(false);
  const [fs, setFs] = useState<FsKind>("fat32");
  const [label, setLabel] = useState("");
  const [loopback, setLoopback] = useState(false);
  const [verify, setVerify] = useState(true);
  const [plan, setPlan] = useState<WritePlan | null>(null);
  const [planning, setPlanning] = useState(false);
  const [confirm, setConfirm] = useState("");
  const [taskId, setTaskId] = useState<number | null>(null);
  const task = taskId != null ? tasks[taskId] : null;
  const running = task && (task.state === "running" || task.state === "queued");

  const loadDevices = useCallback(async () => {
    setLoadingDevices(true);
    try {
      setDevices(await api.devicesList());
    } catch (e) {
      fail(e, "Не вдалося отримати перелік дисків");
    } finally {
      setLoadingDevices(false);
    }
  }, [fail]);

  useEffect(() => {
    void loadDevices();
  }, [loadDevices]);

  useEffect(() => {
    setTarget(null);
    setPlan(null);
  }, [mode]);

  const req: WriteRequest | null =
    image && target
      ? {
          imagePath: image,
          targetPath: target,
          mode,
          filesystem: mode === "extractBoot" ? fs : null,
          label: mode === "extractBoot" && label.trim() ? label.trim() : null,
          copyIsoForLoopback: mode === "extractBoot" && loopback,
          verify,
        }
      : null;

  const review = async () => {
    if (!req) return;
    setPlanning(true);
    setConfirm("");
    try {
      setPlan(await api.writePlan(req));
    } catch (e) {
      fail(e);
    } finally {
      setPlanning(false);
    }
  };

  const start = async () => {
    if (!req || !plan) return;
    try {
      const id = await api.writeStart(req, confirm.trim());
      setTaskId(id);
      set({ bottomOpen: true, bottomTab: "tasks" });
    } catch (e) {
      fail(e);
    }
  };

  const disks = devices?.disks ?? [];
  const visibleDisks = useMemo(
    () => disks.filter((d) => showSystem || !devices?.assessments[d.path]?.system || mode !== "rawDisk"),
    [disks, devices, showSystem, mode],
  );
  const hiddenCount = disks.length - visibleDisks.length;

  const grubText: string | null = task?.state === "done" ? (task.result?.grubConfig ?? null) : (plan?.grubPreview ?? null);

  const saveGrub = async () => {
    if (!grubText) return;
    const p = await save({ title: "Зберегти фрагмент GRUB", defaultPath: "40_isoforge.cfg" });
    if (!p) return;
    try {
      await api.saveTextFile(p, grubText);
      toast("success", "Конфіг GRUB збережено");
    } catch (e) {
      fail(e);
    }
  };

  // ---------------- Крок 3: виконання / результат ----------------
  if (task) {
    return (
      <Modal
        title="Запис на пристрій"
        icon={<Usb className="h-5 w-5" />}
        onClose={() => set({ dialog: null })}
        closable={!running}
        width="max-w-3xl"
        footer={
          running ? (
            <Button variant="danger" onClick={() => void api.taskCancel(task.id)}>
              Зупинити
            </Button>
          ) : (
            <>
              {grubText && <Button onClick={() => void saveGrub()}>Зберегти конфіг GRUB…</Button>}
              <Button variant="primary" onClick={() => set({ dialog: null })}>
                Закрити
              </Button>
            </>
          )
        }
      >
        <div className="mb-2 flex justify-between text-[13px]">
          <span className="font-medium">{task.title}</span>
          <span className="tabular-nums text-zinc-500">{task.progress != null ? `${Math.round(task.progress * 100)}%` : ""}</span>
        </div>
        <ProgressBar value={task.progress} state={task.state} />
        <div className="selectable mt-2 text-[12.5px] text-zinc-600 dark:text-zinc-400">
          {task.error ? (
            <span className="text-red-600">
              {task.error.message}
              {task.error.hint && <span className="block text-zinc-500">{task.error.hint}</span>}
            </span>
          ) : (
            task.message
          )}
        </div>
        {running && <div className="mt-3 text-[12px] text-amber-600">Не від'єднуйте пристрій до завершення операції.</div>}
        {task.state === "done" && task.result?.verified && <div className="mt-3 text-[12.5px] text-emerald-600">Перевірка пройдена: дані на пристрої збігаються з образом.</div>}
        {task.state === "done" && grubText && (
          <div className="mt-4">
            <div className="mb-1 flex items-center justify-between">
              <span className="text-[12.5px] font-semibold">Фрагмент меню GRUB2 (також записано у isoforge/grub.cfg на розділі)</span>
              <CopyButton text={grubText} />
            </div>
            <pre className="selectable max-h-72 overflow-auto rounded-md bg-zinc-100 p-2.5 font-mono text-[11.5px] dark:bg-zinc-950">{grubText}</pre>
          </div>
        )}
      </Modal>
    );
  }

  // ---------------- Крок 2: dry-run + підтвердження ----------------
  if (plan) {
    const t = plan.target;
    const confirmed = confirm.trim() === t.confirmName;
    return (
      <Modal
        title="Перевірка перед записом"
        icon={<ShieldAlert className="h-5 w-5" />}
        onClose={() => set({ dialog: null })}
        width="max-w-3xl"
        footer={
          <>
            <Button icon={<ArrowLeft className="h-4 w-4" />} onClick={() => setPlan(null)}>
              Назад
            </Button>
            <Button variant="danger" disabled={!plan.canProceed || !confirmed} onClick={() => void start()}>
              {plan.mode === "extractBoot" ? "Форматувати і записати" : "Записати"}
            </Button>
          </>
        }
      >
        <div className="rounded-lg border-2 border-red-500/40 bg-red-500/5 p-3">
          <div className="mb-2 flex items-center gap-2 text-[13px] font-semibold text-red-700 dark:text-red-300">
            <AlertOctagon className="h-4 w-4" /> Дані на цілі буде знищено
          </div>
          <div className="grid grid-cols-[110px_1fr] gap-y-1 text-[12.5px]">
            <span className="text-zinc-500">Шлях</span>
            <span className="selectable font-mono font-semibold">{t.path}</span>
            <span className="text-zinc-500">Ім'я</span>
            <span className="font-mono font-semibold">{t.confirmName}</span>
            <span className="text-zinc-500">Розмір</span>
            <span>{bytes(t.size)}</span>
            {t.kind === "part" && (
              <>
                <span className="text-zinc-500">Мітка</span>
                <span>{t.label || "—"}</span>
                <span className="text-zinc-500">Файлова система</span>
                <span>{t.fstype || "—"}</span>
                <span className="text-zinc-500">Диск</span>
                <span>
                  {t.diskName} {t.diskModel && `· ${t.diskModel}`}
                </span>
              </>
            )}
            {t.kind === "disk" && (
              <>
                <span className="text-zinc-500">Модель</span>
                <span>{t.model || "—"}</span>
              </>
            )}
            {t.mountpoints.length > 0 && (
              <>
                <span className="text-zinc-500">Змонтовано</span>
                <span>{t.mountpoints.join(", ")}</span>
              </>
            )}
            <span className="text-zinc-500">Образ</span>
            <span className="truncate">
              {baseName(image)} · {bytes(plan.imageSize)}
            </span>
            {plan.newLabel && (
              <>
                <span className="text-zinc-500">Нова мітка</span>
                <span>{plan.newLabel}</span>
              </>
            )}
          </div>
        </div>

        <div className="mt-4">
          <h3 className="mb-2 text-[13px] font-semibold">Перевірки</h3>
          <CheckList checks={plan.checks} />
        </div>
        <div className="mt-4">
          <h3 className="mb-2 text-[13px] font-semibold">Що буде зроблено</h3>
          <ol className="list-decimal space-y-0.5 pl-5 text-[12.5px] text-zinc-600 dark:text-zinc-400">
            {plan.steps.map((s, i) => (
              <li key={i}>{s}</li>
            ))}
          </ol>
        </div>
        {plan.grubPreview && (
          <details className="mt-4">
            <summary className="cursor-pointer text-[13px] font-semibold">Попередній перегляд меню GRUB2</summary>
            <pre className="selectable mt-2 max-h-56 overflow-auto rounded-md bg-zinc-100 p-2.5 font-mono text-[11.5px] dark:bg-zinc-950">{plan.grubPreview}</pre>
          </details>
        )}

        {plan.canProceed ? (
          <div className="mt-5">
            <Field label={`Для підтвердження введіть ім'я пристрою: ${t.confirmName}`}>
              <input
                className={clsx("input font-mono", confirm && !confirmed && "border-red-400 focus:border-red-500 focus:ring-red-500/20")}
                value={confirm}
                onChange={(e) => setConfirm(e.target.value)}
                placeholder={t.confirmName}
                autoFocus
                spellCheck={false}
              />
            </Field>
          </div>
        ) : (
          <div className="mt-5 rounded-md bg-red-500/10 p-2.5 text-[12.5px] text-red-700 dark:text-red-300">
            Запис неможливий — усуньте блокувальні причини вище.
          </div>
        )}
      </Modal>
    );
  }

  // ---------------- Крок 1: налаштування ----------------
  const wantDisk = mode === "rawDisk";
  return (
    <Modal
      title="Записати образ на USB / розділ"
      icon={<Usb className="h-5 w-5" />}
      onClose={() => set({ dialog: null })}
      width="max-w-4xl"
      footer={
        <>
          <Button onClick={() => set({ dialog: null })}>Скасувати</Button>
          <Button variant="primary" disabled={!req} busy={planning} onClick={() => void review()}>
            Далі: перевірка (dry-run)
          </Button>
        </>
      }
    >
      <Field label="Образ">
        <div className="flex gap-1.5">
          <input className="input font-mono text-[12px]" value={image} onChange={(e) => setImage(e.target.value)} spellCheck={false} />
          <Button
            icon={<FolderSearch className="h-4 w-4" />}
            onClick={() =>
              void pickImage("Виберіть образ для запису").then((p) => {
                if (p) setImage(p);
              })
            }
          />
        </div>
      </Field>

      <div className="mt-4 grid grid-cols-3 gap-2">
        {MODES.map((m) => {
          const I = m.icon;
          return (
            <button
              key={m.id}
              onClick={() => setMode(m.id)}
              className={clsx(
                "rounded-lg border p-3 text-left transition",
                mode === m.id ? "border-accent-500 bg-accent-500/10 ring-1 ring-accent-500" : "border-zinc-200 hover:bg-zinc-50 dark:border-zinc-800 dark:hover:bg-zinc-800/50",
              )}
            >
              <div className="flex items-center gap-2 text-[13px] font-semibold">
                <I className="h-4 w-4 text-accent-600" />
                {m.title}
              </div>
              <div className="mt-1 text-[12px] leading-snug text-zinc-500">{m.desc}</div>
              {m.recommended && <div className="mt-1.5"><Tag tone="green">рекомендовано для мультизавантаження</Tag></div>}
            </button>
          );
        })}
      </div>

      <div className="mt-4 flex items-center justify-between">
        <h3 className="text-[13px] font-semibold">{wantDisk ? "Цільовий диск" : "Цільовий розділ"}</h3>
        <div className="flex items-center gap-3">
          {wantDisk && hiddenCount > 0 && (
            <Checkbox checked={showSystem} onChange={setShowSystem}>
              показати системні ({hiddenCount})
            </Checkbox>
          )}
          <Button variant="ghost" icon={<RefreshCw className={clsx("h-4 w-4", loadingDevices && "animate-spin")} />} onClick={() => void loadDevices()}>
            Оновити
          </Button>
        </div>
      </div>
      <div className="mt-2 max-h-72 space-y-0.5 overflow-auto rounded-lg border border-zinc-200 p-1 dark:border-zinc-800">
        {visibleDisks.map((d) => (
          <div key={d.path}>
            <DeviceRow
              dev={d}
              a={devices?.assessments[d.path]}
              selectable={wantDisk}
              selected={target === d.path}
              onSelect={() => setTarget(d.path)}
            />
            {!wantDisk &&
              d.children
                .filter((c) => c.kind === "part")
                .map((p) => (
                  <DeviceRow
                    key={p.path}
                    dev={p}
                    a={devices?.assessments[p.path]}
                    selectable
                    indent
                    selected={target === p.path}
                    onSelect={() => setTarget(p.path)}
                  />
                ))}
          </div>
        ))}
        {devices && !visibleDisks.length && <div className="p-4 text-center text-zinc-400">Придатних пристроїв не знайдено. Під'єднайте USB-накопичувач і натисніть «Оновити».</div>}
        {!devices && loadingDevices && <div className="p-4 text-center text-zinc-400">Пошук пристроїв…</div>}
      </div>
      <div className="mt-1.5 flex items-center gap-1.5 text-[11.5px] text-zinc-500">
        <Lock className="h-3 w-3 text-red-500" /> Заблоковано: розділи /, /boot, /boot/efi, /home, swap, ESP, Recovery, MSR, C:\ та диски з ними.
      </div>

      {mode === "extractBoot" ? (
        <div className="mt-4 grid grid-cols-[160px_1fr] gap-3">
          <Field label="Файлова система">
            <select className="input" value={fs} onChange={(e) => setFs(e.target.value as FsKind)}>
              <option value="fat32">FAT32 (до 4 ГБ на файл)</option>
              <option value="exfat">exFAT</option>
              <option value="ntfs">NTFS</option>
            </select>
          </Field>
          <Field label="Мітка розділу (необов'язково — інакше з мітки ISO)">
            <input className="input" value={label} onChange={(e) => setLabel(e.target.value)} maxLength={32} />
          </Field>
          <div className="col-span-2">
            <Checkbox checked={loopback} onChange={setLoopback}>
              Також скопіювати ISO у /isos/ і додати пункт меню GRUB з <code className="font-mono">loopback</code>
            </Checkbox>
          </div>
        </div>
      ) : (
        <div className="mt-4">
          <Checkbox checked={verify} onChange={setVerify}>
            Перевірити після запису (прочитати з пристрою і порівняти з образом)
          </Checkbox>
        </div>
      )}
    </Modal>
  );
}

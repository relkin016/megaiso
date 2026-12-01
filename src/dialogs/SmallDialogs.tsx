import { CheckCircle2, Info, Pencil, Wrench, XCircle } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button, CopyButton, Field, Modal } from "../components/ui";
import { api, errorOf, type ToolStatus } from "../lib/api";
import { useStore } from "../store";

export function PromptDialog({
  title,
  label,
  initial,
  confirmText,
  onSubmit,
}: {
  title: string;
  label: string;
  initial: string;
  confirmText: string;
  onSubmit: (v: string) => Promise<void> | void;
}) {
  const set = useStore((s) => s.set);
  const [value, setValue] = useState(initial);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const ref = useRef<HTMLInputElement>(null);
  useEffect(() => {
    ref.current?.focus();
    const dot = initial.lastIndexOf(".");
    ref.current?.setSelectionRange(0, dot > 0 ? dot : initial.length);
  }, [initial]);
  const submit = async () => {
    setBusy(true);
    try {
      await onSubmit(value.trim());
      set({ dialog: null });
    } catch (e) {
      setError(errorOf(e).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Modal
      title={title}
      icon={<Pencil className="h-5 w-5" />}
      onClose={() => set({ dialog: null })}
      width="max-w-md"
      footer={
        <>
          <Button onClick={() => set({ dialog: null })}>Скасувати</Button>
          <Button variant="primary" busy={busy} disabled={!value.trim()} onClick={() => void submit()}>
            {confirmText}
          </Button>
        </>
      }
    >
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <Field label={label}>
          <input ref={ref} className="input" value={value} onChange={(e) => setValue(e.target.value)} />
        </Field>
        {error && <div className="mt-2 text-[12px] text-red-600">{error}</div>}
      </form>
    </Modal>
  );
}

export function ToolsDialog() {
  const set = useStore((s) => s.set);
  const info = useStore((s) => s.info);
  const [tools, setTools] = useState<ToolStatus[] | null>(null);
  useEffect(() => {
    void api.toolsStatus().then(setTools);
  }, []);
  return (
    <Modal title="Зовнішні утиліти" icon={<Wrench className="h-5 w-5" />} onClose={() => set({ dialog: null })} width="max-w-2xl" footer={<Button onClick={() => set({ dialog: null })}>Закрити</Button>}>
      <p className="mb-3 text-[12.5px] text-zinc-500">
        IsoForge не імітує операції: якщо потрібної утиліти немає, відповідна дія повідомить про це з підказкою, як її встановити.
      </p>
      <div className="space-y-2">
        {tools?.map((t) => (
          <div key={t.id} className="flex items-start gap-2.5 rounded-lg border border-zinc-200 p-2.5 dark:border-zinc-800">
            {t.found ? <CheckCircle2 className="mt-0.5 h-4 w-4 text-emerald-500" /> : <XCircle className="mt-0.5 h-4 w-4 text-red-500" />}
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-2">
                <span className="font-mono text-[12.5px] font-semibold">{t.id}</span>
                <span className="text-[12px] text-zinc-500">{t.purpose}</span>
              </div>
              {t.found ? (
                <div className="selectable truncate font-mono text-[11.5px] text-zinc-500">{t.path}</div>
              ) : (
                <div className="flex items-center gap-1">
                  <code className="selectable font-mono text-[11.5px] text-amber-700 dark:text-amber-400">{t.installHint}</code>
                  <CopyButton text={t.installHint} />
                </div>
              )}
            </div>
          </div>
        ))}
      </div>
      {info && (
        <div className="mt-3 text-[12px] text-zinc-500">
          Права: {info.privileged ? "адміністратор/root" : info.canElevate ? "звичайний користувач (запис через pkexec)" : "звичайний користувач (підвищення прав недоступне)"}
        </div>
      )}
    </Modal>
  );
}

export function AboutDialog() {
  const set = useStore((s) => s.set);
  const info = useStore((s) => s.info);
  return (
    <Modal title="Про IsoForge" icon={<Info className="h-5 w-5" />} onClose={() => set({ dialog: null })} width="max-w-md" footer={<Button onClick={() => set({ dialog: null })}>Закрити</Button>}>
      <div className="flex items-center gap-4">
        <img src="/app-icon.svg" alt="" className="h-16 w-16" />
        <div>
          <div className="text-[16px] font-semibold">IsoForge {info?.version}</div>
          <div className="text-[12.5px] text-zinc-500">Редактор ISO-образів, хеші, порівняння та безпечний запис на USB і розділи.</div>
          <div className="mt-1 text-[12px] text-zinc-400">
            Tauri 2 · Rust · React · {info?.platform}
          </div>
        </div>
      </div>
      <div className="mt-4 grid grid-cols-2 gap-x-4 gap-y-1 text-[12px] text-zinc-500">
        <span><span className="kbd">Ctrl</span>+<span className="kbd">O</span> відкрити образ</span>
        <span><span className="kbd">Ctrl</span>+<span className="kbd">S</span> зберегти ISO</span>
        <span><span className="kbd">Ctrl</span>+<span className="kbd">N</span> новий образ</span>
        <span><span className="kbd">Ins</span> додати вибране</span>
        <span><span className="kbd">Del</span> видалити з образу</span>
        <span><span className="kbd">F2</span> перейменувати</span>
        <span><span className="kbd">Backspace</span> вгору</span>
        <span><span className="kbd">F5</span> оновити</span>
      </div>
    </Modal>
  );
}

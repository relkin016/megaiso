import { open } from "@tauri-apps/plugin-dialog";
import { useStore } from "../store";
import { api, isImageName, type NodeView, type TaskInfo } from "./api";
import { baseName } from "./format";

const S = () => useStore.getState();

const IMAGE_FILTERS = [
  { name: "Образи дисків", extensions: ["iso", "img", "udf", "wim", "bin", "nrg", "mdf", "dmg", "vhd", "vhdx"] },
  { name: "Архіви", extensions: ["zip", "7z", "tar", "gz", "xz"] },
  { name: "Усі файли", extensions: ["*"] },
];

export async function pickImage(title = "Відкрити образ"): Promise<string | null> {
  const p = await open({ title, multiple: false, directory: false, filters: IMAGE_FILTERS, defaultPath: S().fsListing?.path });
  return typeof p === "string" ? p : null;
}

export async function actionOpenImage() {
  const p = await pickImage();
  if (p) await S().openImage(p);
}

export async function actionNewImage() {
  const s = S();
  if (s.session && hasChanges()) {
    if (!window.confirm("Поточний образ має незбережені зміни. Створити новий?")) return;
  }
  await s.newImage("NEW_IMAGE");
  s.toast("info", "Створено порожній образ — перетягніть файли з лівої панелі");
}

export function hasChanges(): boolean {
  const sum = S().session?.summary;
  if (!sum) return false;
  return sum.addedFiles + sum.addedDirs + sum.deleted + sum.renamed + sum.replaced > 0;
}

export async function actionAddFiles(directory: boolean) {
  const p = await open({
    title: directory ? "Додати папку в образ" : "Додати файли в образ",
    multiple: true,
    directory,
    defaultPath: S().fsListing?.path,
  });
  const list = Array.isArray(p) ? p : typeof p === "string" ? [p] : [];
  if (list.length) await S().addToImage(list);
}

export function actionAddSelectedFs() {
  const s = S();
  if (!s.fsSelected.length) {
    s.toast("info", "Виберіть файли в лівій панелі");
    return;
  }
  void s.addToImage(s.fsSelected);
}

export function actionNewFolder() {
  const s = S();
  if (!s.session) return;
  s.set({
    dialog: {
      kind: "prompt",
      title: "Нова папка в образі",
      label: "Ім'я папки",
      initial: "Нова папка",
      confirmText: "Створити",
      onSubmit: async (name) => {
        await api.sessionMkdir(S().dirView?.dirId ?? 0, name);
        await S().refreshImage();
      },
    },
  });
}

export function actionRename() {
  const s = S();
  const id = s.imgSelected[0];
  const node = s.dirView?.entries.find((e) => e.id === id);
  if (!node || node.status === "deleted") return;
  s.set({
    dialog: {
      kind: "prompt",
      title: "Перейменувати",
      label: "Нове ім'я",
      initial: node.name,
      confirmText: "Перейменувати",
      onSubmit: async (name) => {
        await api.sessionRename(id, name);
        await S().refreshImage();
      },
    },
  });
}

export async function actionDelete() {
  const s = S();
  const ids = s.imgSelected.filter((id) => s.dirView?.entries.find((e) => e.id === id)?.status !== "deleted");
  if (!ids.length) return;
  try {
    await api.sessionDelete(ids);
    await s.refreshImage();
  } catch (e) {
    s.fail(e);
  }
}

export async function actionRestore() {
  const s = S();
  if (!s.imgSelected.length) return;
  try {
    await api.sessionRestore(s.imgSelected);
    await s.refreshImage();
  } catch (e) {
    s.fail(e);
  }
}

export async function actionExtract(toChosenDir: boolean) {
  const s = S();
  const ids = s.imgSelected.length ? s.imgSelected : [];
  if (!ids.length) {
    s.toast("info", "Виберіть елементи в образі");
    return;
  }
  let dest = s.fsListing?.path ?? null;
  if (toChosenDir || !dest) {
    const p = await open({ title: "Куди витягнути", directory: true, multiple: false, defaultPath: dest ?? undefined });
    dest = typeof p === "string" ? p : null;
  }
  if (dest) await s.extractTo(ids, dest);
}

export function actionBuild() {
  const s = S();
  if (!s.session) {
    s.toast("info", "Спершу відкрийте образ або створіть новий");
    return;
  }
  s.set({ dialog: { kind: "build" } });
}

export function actionHash() {
  const s = S();
  const files = s.fsSelected.filter((p) => !s.fsListing?.entries.find((e) => e.path === p)?.isDir);
  const paths = files.length ? files : s.session?.basePath ? [s.session.basePath] : [];
  s.set({ dialog: { kind: "hash", paths } });
}

export function actionCompare() {
  const s = S();
  const imgs = s.fsSelected.filter((p) => isImageName(baseName(p)));
  s.set({ dialog: { kind: "compare", a: imgs[0] ?? s.session?.basePath ?? undefined, b: imgs[1] } });
}

export function actionWrite() {
  const s = S();
  const sel = s.fsSelected.find((p) => isImageName(baseName(p)));
  s.set({ dialog: { kind: "write", image: sel ?? s.session?.basePath ?? undefined } });
}

/** Чекає завершення фонової задачі (за подіями task-update у сховищі). */
export function waitTask(id: number): Promise<TaskInfo> {
  return new Promise((resolve) => {
    const check = (t?: TaskInfo) => t && (t.state === "done" || t.state === "failed" || t.state === "cancelled");
    const now = S().tasks[id];
    if (check(now)) return resolve(now);
    const unsub = useStore.subscribe((st) => {
      const t = st.tasks[id];
      if (check(t)) {
        unsub();
        resolve(t);
      }
    });
  });
}

/** WIM/ESD з образу: витягуємо у тимчасовий каталог і відкриваємо редактор із заміною в образі. */
export async function actionWimFromImage(node: NodeView) {
  const s = S();
  try {
    const dir = await api.tempDir();
    const id = await api.extractStart([node.id], dir);
    s.set({ bottomOpen: true, bottomTab: "tasks" });
    s.toast("info", `Витягування ${node.name} для редагування…`);
    const t = await waitTask(id);
    if (t.state !== "done") return;
    const path: string | undefined = t.result?.items?.[0];
    if (path) S().set({ dialog: { kind: "wim", sources: [path], replace: { nodeId: node.id, name: node.name } } });
  } catch (e) {
    s.fail(e);
  }
}

export function actionWim() {
  const s = S();
  const wims = s.fsSelected.filter((p) => /\.(wim|esd|swm)$/i.test(p));
  s.set({ dialog: { kind: "wim", sources: wims } });
}

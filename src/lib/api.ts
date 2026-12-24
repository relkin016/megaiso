import { invoke } from "@tauri-apps/api/core";

// ---- Типи, що віддзеркалюють serde-структури бекенду (camelCase) ----

export interface AppError {
  message: string;
  hint?: string;
}

export interface AppInfo {
  version: string;
  platform: string;
  arch: string;
  privileged: boolean;
  canElevate: boolean;
}

export interface ToolStatus {
  id: string;
  purpose: string;
  found: boolean;
  path: string | null;
  installHint: string;
}

export interface FsEntry {
  name: string;
  path: string;
  isDir: boolean;
  isSymlink: boolean;
  hidden: boolean;
  size: number;
  mtime: number | null;
  ext: string;
}

export interface DirListing {
  path: string;
  parent: string | null;
  entries: FsEntry[];
  freeSpace: number | null;
}

export interface Place {
  name: string;
  path: string;
  kind: string;
}

export interface IsoInfo {
  volumeId: string;
  systemId: string;
  publisher: string;
  uuid: string | null;
  hasJoliet: boolean;
  hasRockRidge: boolean;
  hasUdf: boolean;
  hasElTorito: boolean;
  volumeBytes: number;
  namesFrom: string;
}

export interface ChangeSummary {
  addedFiles: number;
  addedDirs: number;
  deleted: number;
  renamed: number;
  replaced: number;
  liveFiles: number;
  liveBytes: number;
}

export interface SessionInfo {
  volumeId: string;
  basePath: string | null;
  baseSize: number | null;
  kind: string;
  iso: IsoInfo | null;
  warnings: string[];
  summary: ChangeSummary;
  arches: string[];
}

export type NodeStatus = "original" | "added" | "modified" | "deleted";

export interface NodeView {
  id: number;
  name: string;
  isDir: boolean;
  size: number;
  childCount: number;
  mtime: number | null;
  status: NodeStatus;
  source: string | null;
  path: string;
}

export interface DirView {
  dirId: number;
  path: string;
  crumbs: { id: number; name: string }[];
  entries: NodeView[];
  summary: ChangeSummary;
}

export interface DirTreeNode {
  id: number;
  name: string;
  status: NodeStatus;
  children: DirTreeNode[];
}

export type CheckLevel = "ok" | "info" | "warn" | "block";

export interface Check {
  level: CheckLevel;
  message: string;
  hint?: string;
}

export type IsoFormat = "auto" | "iso" | "udf";

export interface BuildOptions {
  output: string;
  volumeId: string;
  keepBoot: boolean;
  format: IsoFormat;
  writeSidecar: boolean;
  efiNoPrompt: boolean;
}

export interface BootSpec {
  layout: "windows" | "isolinux" | "grub" | "efiOnly" | "none";
  bios: { image: string; loadSize: number; infoTable: boolean; catalog: string; hideCatalog: boolean } | null;
  efi: string | null;
}

export interface BuildResult {
  path: string;
  size: number;
  sha256: string;
  sidecar: string | null;
  format: "iso" | "udf";
  tool: string;
}

export interface BuildPlan {
  output: string;
  volumeId: string;
  mode: "new" | "edit" | "repack";
  format: "iso" | "udf";
  tool: string;
  boot: BootSpec;
  summary: ChangeSummary;
  estimatedSize: number;
  freeSpace: number | null;
  checks: Check[];
  opsPreview: string[];
  canProceed: boolean;
}

export type TaskState = "queued" | "running" | "done" | "failed" | "cancelled";

export interface TaskInfo {
  id: number;
  kind: string;
  title: string;
  state: TaskState;
  progress: number | null;
  message: string;
  result: any;
  error: AppError | null;
  createdAt: number;
  finishedAt: number | null;
}

export interface LogLine {
  ts: number;
  level: string;
  taskId: number | null;
  message: string;
}

export interface Algos {
  sha256: boolean;
  md5: boolean;
}

export interface HashOutcome {
  path: string;
  size: number;
  sha256: string | null;
  md5: string | null;
  expected: string | null;
  expectedAlgo: "sha256" | "md5" | null;
  expectedSource: string | null;
  matches: boolean | null;
}

export interface DiffItem {
  path: string;
  change: "added" | "removed" | "changed" | "retyped";
  isDir: boolean;
  sizeA: number | null;
  sizeB: number | null;
  detail: string;
}

export interface CompareResult {
  a: { path: string; label: string };
  b: { path: string; label: string };
  deep: boolean;
  note: string | null;
  diff: { items: DiffItem[]; added: number; removed: number; changed: number; unchanged: number; hashed: number };
}

export interface BlockDevice {
  path: string;
  name: string;
  kind: "disk" | "part" | "other";
  rawType: string;
  size: number;
  model: string;
  vendor: string;
  serial: string;
  transport: string;
  removable: boolean;
  readOnly: boolean;
  fstype: string;
  label: string;
  uuid: string;
  partType: string;
  partLabel: string;
  mountpoints: string[];
  flags: string[];
  driveLetter: string | null;
  children: BlockDevice[];
}

export interface Assessment {
  system: boolean;
  blockers: string[];
  warnings: string[];
}

export interface DevicesView {
  disks: BlockDevice[];
  assessments: Record<string, Assessment>;
}

export type WriteMode = "rawDisk" | "rawPartition" | "extractBoot";
export type FsKind = "fat32" | "exfat" | "ntfs";

export interface WriteRequest {
  imagePath: string;
  targetPath: string;
  mode: WriteMode;
  filesystem?: FsKind | null;
  label?: string | null;
  copyIsoForLoopback: boolean;
  verify: boolean;
}

export interface WritePlan {
  mode: WriteMode;
  target: {
    path: string;
    confirmName: string;
    kind: "disk" | "part" | "other";
    label: string;
    fstype: string;
    size: number;
    model: string;
    mountpoints: string[];
    diskName: string;
    diskModel: string;
  };
  imageSize: number;
  newLabel: string | null;
  checks: Check[];
  steps: string[];
  grubPreview: string | null;
  canProceed: boolean;
}

export interface WimImage {
  index: number;
  name: string;
  description: string;
  displayName: string;
  editionId: string;
  architecture: string;
  languages: string;
  version: string;
  totalBytes: number;
  fileCount: number;
}

export interface WimInfo {
  path: string;
  size: number;
  compression: string;
  solid: boolean;
  bootIndex: number;
  part: string;
  images: WimImage[];
}

export type WimFormat = "esd" | "wimMax" | "wimFast" | "wimNone";

export interface ComposeItem {
  source: string;
  index: number;
  name: string;
  description: string;
  totalBytes: number;
}

export interface ComposeRequest {
  items: ComposeItem[];
  output: string;
  format: WimFormat;
  check: boolean;
}

// ---- Виклики ----

export function errorOf(e: unknown): AppError {
  if (e && typeof e === "object" && "message" in e) return e as AppError;
  return { message: String(e) };
}

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),
  toolsStatus: () => invoke<ToolStatus[]>("tools_status"),
  fsList: (path: string, showHidden: boolean) => invoke<DirListing>("fs_list", { path, showHidden }),
  fsPlaces: () => invoke<Place[]>("fs_places"),
  fsHome: () => invoke<string>("fs_home"),
  saveTextFile: (path: string, content: string) => invoke<void>("save_text_file", { path, content }),

  sessionNew: (volumeId: string) => invoke<SessionInfo>("session_new", { volumeId }),
  sessionOpen: (path: string) => invoke<SessionInfo>("session_open", { path }),
  sessionClose: () => invoke<void>("session_close"),
  sessionInfo: () => invoke<SessionInfo | null>("session_info"),
  sessionList: (dirId: number) => invoke<DirView>("session_list", { dirId }),
  sessionTree: () => invoke<DirTreeNode>("session_tree"),
  sessionAdd: (dirId: number, paths: string[]) => invoke<string[]>("session_add", { dirId, paths }),
  sessionMkdir: (dirId: number, name: string) => invoke<number>("session_mkdir", { dirId, name }),
  sessionRename: (id: number, name: string) => invoke<void>("session_rename", { id, name }),
  sessionDelete: (ids: number[]) => invoke<number>("session_delete", { ids }),
  sessionRestore: (ids: number[]) => invoke<number>("session_restore", { ids }),
  sessionSetLabel: (label: string) => invoke<void>("session_set_label", { label }),
  sessionReplaceFile: (id: number, hostPath: string) => invoke<void>("session_replace_file", { id, hostPath }),
  tempDir: () => invoke<string>("temp_dir"),

  wimInfo: (path: string) => invoke<WimInfo>("wim_info", { path }),
  wimCompose: (req: ComposeRequest) => invoke<number>("wim_compose", { req }),
  wimDefaultNames: (items: [string, string][]) => invoke<string[]>("wim_default_names", { items }),

  buildPlan: (opts: BuildOptions) => invoke<BuildPlan>("build_plan", { opts }),
  buildStart: (opts: BuildOptions) => invoke<number>("build_start", { opts }),
  extractStart: (ids: number[], destDir: string) => invoke<number>("extract_start", { ids, destDir }),
  hashStart: (paths: string[], algos: Algos, expected: string | null) =>
    invoke<number>("hash_start", { paths, algos, expected }),
  compareStart: (a: string, b: string, deep: boolean) => invoke<number>("compare_start", { a, b, deep }),

  devicesList: () => invoke<DevicesView>("devices_list"),
  writePlan: (req: WriteRequest) => invoke<WritePlan>("write_plan", { req }),
  writeStart: (req: WriteRequest, confirm: string) => invoke<number>("write_start", { req, confirm }),

  tasksList: () => invoke<TaskInfo[]>("tasks_list"),
  taskCancel: (id: number) => invoke<boolean>("task_cancel", { id }),
  tasksClear: () => invoke<void>("tasks_clear"),
  logsGet: () => invoke<LogLine[]>("logs_get"),
};

export const IMAGE_EXTS = ["iso", "img", "udf", "zip", "7z", "wim", "dmg", "vhd", "vhdx", "bin", "nrg", "mdf", "tar", "xz", "gz"];
export const WIM_EXTS = ["wim", "esd", "swm"];
export const isWimName = (name: string) => WIM_EXTS.includes(name.split(".").pop()?.toLowerCase() ?? "");
export const isImageName = (name: string) => IMAGE_EXTS.includes(name.split(".").pop()?.toLowerCase() ?? "");

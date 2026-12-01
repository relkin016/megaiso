import { Disc3, File, FileArchive, FileCode2, FileImage, FileText, Folder, FolderSymlink, Package } from "lucide-react";
import clsx from "clsx";

const ARCH = ["zip", "7z", "tar", "gz", "xz", "bz2", "zst", "rar", "wim"];
const DISC = ["iso", "img", "udf", "bin", "nrg", "mdf", "dmg", "vhd", "vhdx"];
const IMG = ["png", "jpg", "jpeg", "gif", "svg", "bmp", "webp", "ico"];
const TEXT = ["txt", "md", "cfg", "conf", "ini", "log", "json", "xml", "yaml", "yml", "inf"];
const CODE = ["sh", "py", "js", "ts", "c", "h", "rs", "efi", "exe", "bat", "ps1"];
const PKG = ["deb", "rpm", "appimage", "msi", "squashfs"];

export function FileIcon({ name, isDir, symlink, className }: { name: string; isDir: boolean; symlink?: boolean; className?: string }) {
  const cls = clsx("h-4 w-4 shrink-0", className);
  if (isDir) {
    const I = symlink ? FolderSymlink : Folder;
    return <I className={clsx(cls, "fill-amber-300/60 text-amber-500 dark:fill-amber-400/20 dark:text-amber-400")} />;
  }
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (DISC.includes(ext)) return <Disc3 className={clsx(cls, "text-accent-600 dark:text-accent-400")} />;
  if (ARCH.includes(ext)) return <FileArchive className={clsx(cls, "text-violet-500")} />;
  if (PKG.includes(ext)) return <Package className={clsx(cls, "text-orange-500")} />;
  if (IMG.includes(ext)) return <FileImage className={clsx(cls, "text-pink-500")} />;
  if (TEXT.includes(ext)) return <FileText className={clsx(cls, "text-zinc-500")} />;
  if (CODE.includes(ext)) return <FileCode2 className={clsx(cls, "text-teal-500")} />;
  return <File className={clsx(cls, "text-zinc-400")} />;
}

// Icons (Lucide), decorative: the element around them carries the label.

import {
  Check,
  CircleAlert,
  CircleCheck,
  Copy,
  ExternalLink,
  FolderOpen,
  Globe,
  HardDriveDownload,
  House,
  Play,
  Power,
  RefreshCw,
  Square,
  TriangleAlert,
  Upload,
  type LucideIcon,
} from "lucide-react";

const ICONS = {
  check: Check,
  copy: Copy,
  external: ExternalLink,
  fail: CircleAlert,
  folder: FolderOpen,
  globe: Globe,
  backup: HardDriveDownload,
  home: House,
  ok: CircleCheck,
  play: Play,
  power: Power,
  refresh: RefreshCw,
  restore: Upload,
  stop: Square,
  warn: TriangleAlert,
} satisfies Record<string, LucideIcon>;

export type IconName = keyof typeof ICONS;

export function Icon({ name, size = 16 }: { name: IconName; size?: number }) {
  const Component = ICONS[name];
  return <Component size={size} strokeWidth={2} aria-hidden focusable={false} className="icon" />;
}

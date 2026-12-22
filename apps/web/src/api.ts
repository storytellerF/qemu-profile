import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";

export type Engine = "work" | "alpine" | "disk";
export type Phase =
  | "starting"
  | "installing"
  | "ready"
  | "running"
  | "booting"
  | "stopped"
  | "stopping"
  | "paused"
  | "recovery-required"
  | "runtime-uncertain"
  | "unknown";
export type Action =
  "install" | "start" | "stop" | "restart" | "quit" | "recover";
export type ServiceState =
  | "disabled"
  | "starting"
  | "tcp"
  | "protocol"
  | "ready"
  | "unhealthy"
  | "unreachable"
  | "unknown";
export type CloneOptions = {
  target: string;
  mode: "full" | "linked";
  template: string | null;
  adapter: string | null;
};
export type Machine = Readonly<{
  id: string;
  name: string;
  engine: Engine;
  nativeLifecycle?: boolean;
  occupancy?: "idle" | "leased" | "reserved" | "unknown";
  launcherOwner?: string | null;
  testOwner?: string | null;
  serviceStatus?: ServiceState | null;
  sshStatus?: ServiceState | null;
  qmpReady?: boolean | null;
  detail?: string | null;
  os: string;
  cpus: number;
  memory: number;
  state: Phase;
  graphical: boolean;
  managed: boolean;
  diskPresent: boolean;
  screenAvailable: boolean;
  sshPort: number | null;
  servicePort: number | null;
  alpineNetwork?: Readonly<{
    testcontainersStart: number;
    testcontainersEnd: number;
    forwards: readonly (readonly [number, number])[];
  }>;
  qmpPort: number | null;
  sshReady: boolean | null;
  serviceReady: boolean | null;
  diskSize: string | null;
  pid: number | null;
  busy: boolean;
  dedicated: boolean;
  accelerator: string | null;
  launch: string | null;
  revision: string | null;
  warnings: readonly string[];
}>;
export type Report = Readonly<{
  machines: readonly Machine[];
  warnings: readonly string[];
}>;
export type Environment = Readonly<{
  home: string;
  cpus: number;
  totalMemory: number;
  usedMemory: number;
  platform: string;
  accelerators: readonly string[];
  qemu: boolean;
  imageTool: boolean;
  bash: boolean;
  python: boolean;
  runtime: boolean;
}>;
export type Preset = Readonly<{
  id: string;
  label: string;
  engine: Engine;
  host: string | null;
}>;
export type Config = Readonly<{
  engine: Engine;
  data: Readonly<Record<string, unknown>>;
  revision: string | null;
}>;
export type PickKind =
  "profile" | "image" | "iso" | "key" | "requirements" | "template" | "adapter";
export type Api = {
  report(): Promise<Report>;
  environment(): Promise<[Environment, readonly Preset[]]>;
  draft(preset: string, name: string): Promise<Config>;
  pick(kind: PickKind): Promise<string | null>;
  importFile(path: string): Promise<Config>;
  document(id: string): Promise<Config>;
  preview(doc: Config, edit: string | null): Promise<Machine>;
  save(doc: Config, edit: string | null): Promise<string>;
  execute(
    vm: Machine,
    action: Action,
    requirements: string | null,
  ): Promise<void>;
  clone(vm: Machine, options: CloneOptions): Promise<string>;
  health(id: string): Promise<Machine>;
  plan(id: string): Promise<unknown>;
  screen(id: string, launch: string | null): Promise<string>;
  saveFrame(png: string): Promise<boolean>;
  hash(path: string): Promise<string>;
  log(id: string): Promise<string>;
  copyAddress(address: string): Promise<void>;
};

const filters: Record<PickKind, string[]> = {
  profile: ["json", "profile"],
  image: ["qcow2", "raw", "img", "qcow", "iso"],
  iso: ["iso", "img"],
  key: [],
  requirements: ["json"],
  template: [],
  adapter: [],
};
export const desktop: Api = {
  report: () => invoke("dashboard"),
  environment: () => invoke("environment"),
  draft: (preset, name) => invoke("draft", { preset, name }),
  pick: (kind) =>
    open({
      multiple: false,
      directory: kind === "template",
      filters: filters[kind].length
        ? [
            { name: "QEMU Profile", extensions: filters[kind] },
            { name: "全部文件", extensions: ["*"] },
          ]
        : [],
    }),
  importFile: (path) => invoke("import_file", { path }),
  document: (id) => invoke("document", { id }),
  preview: (doc, edit) => invoke("preview", { doc, edit }),
  save: (doc, edit) => invoke("save", { doc, edit }),
  execute: ({ id, revision, launch }, action, requirements) =>
    invoke("execute", {
      id,
      request: { revision, launch, action, requirements },
    }),
  clone: ({ id, revision }, opts) =>
    invoke("clone_vm", { id, revision, ...opts }),
  health: (id) => invoke("health", { id }),
  plan: (id) => invoke("launch_plan", { id }),
  screen: (id, launch) => invoke("screen", { id, launch }),
  saveFrame: (png) => invoke("save_frame", { png }),
  hash: (path) => invoke("hash_media", { path }),
  log: (id) => invoke("log_tail", { id }),
  copyAddress: (address) => navigator.clipboard.writeText(address),
};

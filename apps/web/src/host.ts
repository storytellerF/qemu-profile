import type {
  Api,
  CloneOptions,
  ServiceState,
  Action,
  Config,
  Environment,
  Machine,
  PickKind,
  Preset,
  Report,
} from "./api";

export const running = (m: Machine) =>
  ["ready", "running", "booting", "paused", "stopping"].includes(m.state);
export const phases = {
  ready: "已就绪",
  starting: "启动中",
  installing: "安装中",
  running: "运行中",
  booting: "启动中",
  stopped: "已停止",
  stopping: "关机中",
  paused: "已暂停",
  "recovery-required": "待恢复",
  "runtime-uncertain": "需要检查",
  unknown: "状态未知",
};
export const actions = {
  start: "启动",
  stop: "关机",
  restart: "重启",
  install: "安装",
  quit: "强制退出",
  recover: "恢复",
};
export const serviceText: Record<ServiceState, string> = {
  disabled: "未启用",
  starting: "启动中",
  tcp: "仅 TCP 可达",
  protocol: "已收到协议横幅",
  ready: "健康",
  unhealthy: "异常",
  unreachable: "不可达",
  unknown: "未探测",
};
export const osName = (os: string) =>
  ({
    windows: "Windows",
    ubuntu: "Ubuntu",
    macos: "macOS",
    alpine: "Alpine Docker",
    disk: "QEMU x86_64",
  })[os] ?? os;
export const memory = (mb: number) =>
  mb % 1024 === 0 ? mb / 1024 + " GB" : mb + " MB";
export const primary = (m: Machine): Action =>
  running(m)
    ? "stop"
    : !m.diskPresent && m.engine !== "disk"
      ? "install"
      : "start";
export const unsafeState = (m: Machine) =>
  m.busy || !["stopped", "ready", "running", "paused"].includes(m.state);

export const byRole = <T extends Pick<Machine, "engine">>(
  items: readonly T[],
) => ({
  backends: items.filter((item) => item.engine === "alpine"),
  guests: items.filter((item) => item.engine !== "alpine"),
});

// Alpine profiles share an exclusive runtime. The launcher still owns the lock.
export function otherBackend(state: State, m: Machine) {
  if (m.engine !== "alpine" || running(m)) return;
  return state.report.machines.find(
    (item) =>
      item.engine === "alpine" &&
      item.id !== m.id &&
      (running(item) || state.jobs[item.id]),
  );
}

export const backendAddress = (port: number, docker = false) =>
  (docker ? "tcp://" : "") + "127.0.0.1:" + port;

export const portStatus = (connected: boolean | null, docker: boolean) =>
  connected === true
    ? docker
      ? "端口可连接"
      : "已响应"
    : connected === false
      ? "未响应"
      : "未探测";
type Tab = "library" | "presets" | "settings";
type Filter = "all" | "running" | "stopped" | "issues";
export type Editor = Readonly<{
  doc: Config;
  edit: string | null;
  source: string;
  raw: string | null;
  review?: Machine;
}>;
type Modal =
  | { kind: "choose" }
  | { kind: "clone"; machine: Machine; options: CloneOptions }
  | { kind: "report"; title: string; text: string }
  | { kind: "editor"; value: Editor }
  | {
      kind: "confirm";
      machine: Machine;
      action: Action;
      requirements: string | null;
    }
  | { kind: "log"; title: string; text: string };
export type State = Readonly<{
  report: Report;
  env: Environment | null;
  presets: readonly Preset[];
  loading: boolean;
  refreshing: boolean;
  tab: Tab;
  filter: Filter;
  layout: "grid" | "list";
  query: string;
  selected: string | null;
  modal: Modal | null;
  working: string | null;
  jobs: Readonly<Record<string, string>>;
  verified: Readonly<{
    id: string;
    launch: string;
    at: number;
    service: ServiceState;
  }> | null;
  error: string | null;
  connectionError: string | null;
}>;
const initial: State = {
  report: { machines: [], warnings: [] },
  env: null,
  presets: [],
  loading: true,
  refreshing: false,
  tab: "library",
  filter: "all",
  layout: "grid",
  query: "",
  selected: null,
  modal: null,
  working: null,
  jobs: {},
  verified: null,
  error: null,
  connectionError: null,
};
export const filtered = (state: State) =>
  state.report.machines.filter((m) => {
    const query = state.query.trim().toLowerCase();
    const role =
      m.engine === "alpine" ? " 容器后端 testcontainers" : " 工作虚拟机";
    return (
      (m.name + " " + osName(m.os) + role).toLowerCase().includes(query) &&
      (state.filter === "all" ||
        (state.filter === "running" && running(m)) ||
        (state.filter === "stopped" && m.state === "stopped") ||
        (state.filter === "issues" && !running(m) && m.state !== "stopped"))
    );
  });
export type Scheduler = {
  later: (fn: () => void, ms: number) => () => void;
  now: () => number;
};
const clock: Scheduler = {
  later: (fn, ms) => {
    const id = setTimeout(fn, ms);
    return () => clearTimeout(id);
  },
  now: Date.now,
};

class Store<T> {
  private listeners = new Set<() => void>();
  constructor(private value: T) {}
  getSnapshot = () => this.value;
  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  };
  protected patch(change: Partial<T>) {
    this.value = { ...this.value, ...change };
    this.listeners.forEach((fn) => fn());
  }
}
export class Library extends Store<State> {
  private closed = false;
  private visible = false;
  private generation = 0;
  private editing = 0;
  private next?: () => void;
  private messages = new Set<(s: string) => void>();
  constructor(
    readonly api: Api,
    readonly scheduler: Scheduler = clock,
  ) {
    super(initial);
  }
  onMessage(fn: (s: string) => void) {
    this.messages.add(fn);
    return () => {
      this.messages.delete(fn);
    };
  }
  private notify(s: string) {
    if (!this.closed) this.messages.forEach((fn) => fn(s));
  }
  setVisible(visible: boolean) {
    if (this.closed || visible === this.visible) return;
    this.visible = visible;
    this.next?.();
    this.generation++;
    if (visible) void this.refresh();
  }
  close() {
    this.setVisible(false);
    this.closed = true;
    this.editing++;
    this.messages.clear();
  }
  async refresh() {
    if (this.closed || !this.visible) return;
    this.next?.();
    const id = ++this.generation;
    this.patch({ refreshing: true });
    try {
      const [report, env] = await Promise.all([
        this.api.report(),
        this.getSnapshot().env ? null : this.api.environment(),
      ]);
      if (this.generation !== id) return;
      this.patch({
        report,
        connectionError: null,
        ...(env ? { env: env[0], presets: env[1] } : {}),
      });
    } catch (e) {
      if (this.generation === id) this.patch({ connectionError: String(e) });
    } finally {
      if (this.generation === id) {
        this.patch({ loading: false, refreshing: false });
        this.next = this.scheduler.later(() => void this.refresh(), 3500);
      }
    }
  }
  inspect() {
    this.patch({ env: null });
    void this.refresh();
  }
  nav(tab: Tab, selected: string | null = null) {
    this.patch({ tab, selected, error: null });
  }
  view(change: Partial<Pick<State, "query" | "filter" | "layout">>) {
    this.patch(change);
  }
  dismiss() {
    this.editing++;
    this.patch({ modal: null, working: null, error: null });
  }
  clearError() {
    this.patch({ error: null });
  }
  choose() {
    this.patch({ modal: { kind: "choose" }, error: null });
  }
  private async task(
    label: string,
    work: () => Promise<Modal | null | undefined>,
  ) {
    if (this.closed || this.getSnapshot().working) return;
    const ticket = ++this.editing;
    this.patch({ working: label, error: null });
    try {
      const modal = await work();
      if (ticket === this.editing && modal !== undefined) this.patch({ modal });
    } catch (e) {
      if (ticket === this.editing) this.patch({ error: String(e) });
    } finally {
      if (ticket === this.editing) this.patch({ working: null });
    }
  }
  private editor(
    doc: Config,
    source: string,
    edit: string | null = null,
  ): Modal {
    return { kind: "editor", value: { doc, edit, source, raw: null } };
  }
  create(preset: Preset) {
    return this.task("准备预设", async () => {
      const names = this.getSnapshot().report.machines.map((m) =>
        m.name.toLowerCase(),
      );
      let name =
        preset.engine === "alpine" ? "alpine-docker" : preset.id + "-dev";
      const prefix = name;
      for (let i = 2; names.includes(name); i++) name = prefix + "-" + i;
      return this.editor(await this.api.draft(preset.id, name), preset.label);
    });
  }
  importFile() {
    return this.task("读取配置", async () => {
      const path = await this.api.pick("profile");
      if (!path || this.closed) return;
      return this.editor(await this.api.importFile(path), "导入配置");
    });
  }
  edit(m: Machine) {
    return this.task("读取配置", async () =>
      this.editor(await this.api.document(m.id), "编辑配置", m.id),
    );
  }
  showLog(m: Machine) {
    return this.task("读取日志", async () => ({
      kind: "log",
      title: m.name,
      text: await this.api.log(m.id),
    }));
  }
  change(e: Editor, key: string, v: unknown) {
    const data = { ...e.doc.data };
    if (
      key === "name" &&
      !e.edit &&
      e.source !== "导入配置" &&
      typeof data.state_dir === "string" &&
      typeof data.name === "string" &&
      (data.state_dir.endsWith("/" + data.name) ||
        data.state_dir.endsWith("\\" + data.name))
    ) {
      data.state_dir =
        data.state_dir.slice(0, data.state_dir.length - data.name.length) +
        String(v);
    }
    if (v === undefined) delete data[key];
    else data[key] = v;
    if (key === "graphical") {
      if (v === true && !data.qmp_port)
        data.qmp_port = Number(data.ssh_port) + 10;
      if (!v) delete data.qmp_port;
    }
    if (key === "disk_image" && typeof v === "string")
      data.format = /\.qcow2?$/i.test(v) ? "qcow2" : "raw";
    this.setEditor({ ...e, doc: { ...e.doc, data } });
  }
  setEditor(e: Editor) {
    this.patch({ modal: { kind: "editor", value: e }, error: null });
  }
  parse(e: Editor): Config {
    if (e.raw === null) return e.doc;
    const data = JSON.parse(e.raw);
    if (!data || Array.isArray(data) || typeof data !== "object")
      throw Error("请输入 JSON 对象");
    return { ...e.doc, data };
  }
  toggleRaw(e: Editor) {
    try {
      this.setEditor({
        ...e,
        raw: e.raw === null ? JSON.stringify(e.doc.data, null, 2) : null,
        doc: this.parse(e),
      });
    } catch (error) {
      this.patch({ error: String(error) });
    }
  }
  async pick(e: Editor, key: string, kind: PickKind) {
    const before = this.editing;
    try {
      const value = await this.api.pick(kind);
      if (
        value &&
        this.editing === before &&
        !this.closed &&
        this.getSnapshot().modal?.kind === "editor"
      )
        this.change(e, key, value);
    } catch (error) {
      if (!this.closed) this.patch({ error: String(error) });
    }
  }
  hash(e: Editor, path: string) {
    return this.task("计算 SHA-256", async () => {
      const hash = await this.api.hash(path);
      const expected = String(e.doc.data.media_sha256 ?? "");
      if (
        /^[a-f0-9]{64}$/i.test(expected) &&
        hash.toLowerCase() !== expected.toLowerCase()
      )
        throw new Error("介质校验值不一致，已保留原值。请核实安装介质。");
      if (expected.toLowerCase() === hash.toLowerCase())
        this.notify("SHA-256 校验一致");
      return {
        kind: "editor",
        value: {
          ...e,
          doc: { ...e.doc, data: { ...e.doc.data, media_sha256: hash } },
        },
      };
    });
  }
  review(e: Editor) {
    return this.task("校验配置", async () => {
      const doc = this.parse(e);
      const review = await this.api.preview(doc, e.edit);
      return { kind: "editor", value: { ...e, doc, review } };
    });
  }
  save(e: Editor, launch = false) {
    return this.task("保存配置", async () => {
      const id = await this.api.save(e.doc, e.edit);
      if (this.closed) return;
      this.patch({ tab: "library", selected: id, query: "", filter: "all" });
      this.notify("配置已保存");
      await this.refresh();
      const m = this.getSnapshot().report.machines.find((vm) => vm.id === id);
      if (
        launch &&
        m &&
        m.state === "stopped" &&
        !otherBackend(this.getSnapshot(), m)
      )
        return {
          kind: "confirm",
          machine: m,
          action: primary(m),
          requirements: null,
        };
      return null;
    });
  }
  plan(m: Machine) {
    return this.task("读取启动计划", async () => ({
      kind: "report",
      title: m.name + " · 启动计划",
      text: JSON.stringify(await this.api.plan(m.id), null, 2),
    }));
  }
  health(m: Machine) {
    return this.task("核验服务", async () => {
      this.patch({ verified: null });
      const checked = await this.api.health(m.id);
      const current = this.getSnapshot().report.machines.find(
        (item) => item.id === m.id,
      );
      if (
        !checked.launch ||
        checked.launch !== m.launch ||
        current?.launch !== m.launch
      )
        throw Error("实例已变化，请刷新后重试");
      if (checked.sshStatus === "ready") {
        this.patch({
          verified: {
            id: m.id,
            launch: checked.launch,
            at: this.scheduler.now(),
            service: checked.serviceStatus ?? "unknown",
          },
        });
      }
      return {
        kind: "report",
        title: m.name + " · 服务检查",
        text: [
          "SSH · " +
            (checked.sshStatus === "ready"
              ? "主机密钥和用户认证通过"
              : "未通过"),
          "Appium · " + serviceText[checked.serviceStatus ?? "unknown"],
          "QMP · " + (checked.qmpReady ? "已核验" : "未确认"),
          "本次检查通过私有 SSH 连接访问客户机服务。",
        ].join("\n"),
      };
    });
  }
  clone(m: Machine) {
    this.patch({
      modal: {
        kind: "clone",
        machine: m,
        options: {
          target: m.name + "-copy",
          mode: "full",
          template: null,
          adapter: null,
        },
      },
      error: null,
    });
  }
  cloneOptions(options: Partial<CloneOptions>) {
    const modal = this.getSnapshot().modal;
    if (modal?.kind === "clone")
      this.patch({
        modal: { ...modal, options: { ...modal.options, ...options } },
      });
  }
  cloneFile(kind: "template" | "adapter") {
    return this.task("选择文件", async () => {
      const path = await this.api.pick(kind);
      if (path) this.cloneOptions({ [kind]: path });
      return undefined;
    });
  }
  async submitClone() {
    const modal = this.getSnapshot().modal;
    if (modal?.kind !== "clone" || this.getSnapshot().jobs[modal.machine.id])
      return;
    const { machine: m, options } = modal;
    this.dismiss();
    this.patch({ jobs: { ...this.getSnapshot().jobs, [m.id]: "克隆中" } });
    try {
      const id = await this.api.clone(m, options);
      if (this.closed) return;
      await this.refresh();
      if (this.getSnapshot().selected === m.id) this.nav("library", id);
      this.notify("克隆完成，请检查配置后启动");
    } catch (e) {
      if (!this.closed) this.patch({ error: m.name + " · " + String(e) });
    } finally {
      this.finish(m.id);
    }
  }
  private finish(id: string) {
    if (this.closed) return;
    const jobs = { ...this.getSnapshot().jobs };
    delete jobs[id];
    this.patch({ jobs });
    void this.refresh();
  }
  confirm(machine: Machine, action: Action) {
    this.patch({
      modal: { kind: "confirm", machine, action, requirements: null },
      error: null,
    });
  }
  requirements() {
    const modal = this.getSnapshot().modal;
    if (modal?.kind === "confirm")
      return this.task("选择运行要求", async () => ({
        ...modal,
        requirements: await this.api.pick("requirements"),
      }));
  }
  async execute() {
    const modal = this.getSnapshot().modal;
    if (modal?.kind !== "confirm") return;
    const { machine: m, action, requirements } = modal;
    if (this.getSnapshot().jobs[m.id]) return;
    if (otherBackend(this.getSnapshot(), m)) return;
    this.dismiss();
    this.patch({
      jobs: { ...this.getSnapshot().jobs, [m.id]: actions[action] + "中" },
    });
    try {
      await this.api.execute(m, action, requirements);
      this.notify(
        m.name +
          " · " +
          (action === "stop" ? "已发送关机请求" : actions[action] + "完成"),
      );
    } catch (e) {
      if (!this.closed) this.patch({ error: m.name + " · " + String(e) });
    } finally {
      this.finish(m.id);
    }
  }
  async saveFrame(png: string) {
    try {
      if (await this.api.saveFrame(png)) this.notify("截图已保存");
    } catch (e) {
      if (!this.closed) this.patch({ error: String(e) });
    }
  }
  async copyAddress(address: string) {
    try {
      await this.api.copyAddress(address);
      this.notify("连接地址已复制");
    } catch {
      if (!this.closed)
        this.patch({ error: "无法访问剪贴板，请选中地址手动复制。" });
    }
  }
}

type FrameState = Readonly<{
  png: string | null;
  at: number | null;
  error: string | null;
  loading: boolean;
}>;
export class Screen extends Store<FrameState> {
  private active = false;
  private generation = 0;
  private next?: () => void;
  constructor(
    private api: Api,
    private id: string,
    private launch: string | null,
    private interval: number,
    private timer: Scheduler = clock,
  ) {
    super({ png: null, at: null, error: null, loading: false });
  }
  setVisible(active: boolean) {
    if (active === this.active) return;
    this.next?.();
    this.generation++;
    this.active = active;
    if (active) void this.refresh();
  }
  async refresh() {
    if (!this.active) return;
    this.next?.();
    const ticket = ++this.generation;
    this.patch({ loading: true });
    try {
      const png = await this.api.screen(this.id, this.launch);
      if (this.generation === ticket)
        this.patch({ png, at: this.timer.now(), error: null });
    } catch (e) {
      if (this.generation === ticket) this.patch({ error: String(e) });
    } finally {
      if (this.generation === ticket) {
        this.patch({ loading: false });
        this.next = this.timer.later(() => void this.refresh(), this.interval);
      }
    }
  }
}

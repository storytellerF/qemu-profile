import { useEffect, useState, useSyncExternalStore } from "react";
import {
  Activity,
  AlertCircle,
  ArrowLeft,
  ArrowUpRight,
  Check,
  ChevronRight,
  CircleCheck,
  CircleHelp,
  Cpu,
  Database,
  FileText,
  FolderInput,
  HardDrive,
  Layers,
  LayoutGrid,
  List,
  LockKeyhole,
  MemoryStick,
  Monitor,
  MonitorCog,
  Pencil,
  Play,
  Plus,
  Power,
  RefreshCw,
  RotateCcw,
  Search,
  Server,
  Settings2,
  ShieldCheck,
  Square,
  Terminal,
  X,
} from "lucide-react";
import type { Machine, Preset } from "./api";
import {
  Library,
  type State,
  actions,
  serviceText,
  byRole,
  otherBackend,
  osName,
  primary,
  memory,
  running,
  unsafeState,
  filtered,
} from "./host";
import { Badge, Logo, Preview } from "./visuals";
import { BackendConnections, BackendMark, BackendRow } from "./Backends";
import { Dialogs } from "./Dialogs";
import "./style.css";
import "./backends.css";
export type Props = { host: Library; state: State };

export function App({ host }: { host: Library }) {
  const state = useSyncExternalStore(host.subscribe, host.getSnapshot);
  const [message, setMessage] = useState("");
  useEffect(() => {
    const visibility = () => host.setVisible(!document.hidden);
    visibility();
    document.addEventListener("visibilitychange", visibility);
    const off = host.onMessage(setMessage);
    return () => {
      off();
      document.removeEventListener("visibilitychange", visibility);
      host.setVisible(false);
    };
  }, [host]);
  useEffect(() => {
    if (message) {
      const id = setTimeout(() => setMessage(""), 3200);
      return () => clearTimeout(id);
    }
  }, [message]);
  const {
    env,
    tab,
    selected,
    report: { machines, warnings },
  } = state;
  const m = machines.find((item) => item.id === selected);
  const props = { host, state };
  const items = [
    { id: "library", title: "虚拟机", icon: Monitor },
    { id: "presets", title: "预设库", icon: Layers },
    { id: "settings", title: "运行环境", icon: Settings2 },
  ] as const;
  const percent = env?.totalMemory
    ? Math.round((100 * env.usedMemory) / env.totalMemory)
    : 0;
  return (
    <div className="shell">
      <aside>
        <div className="brand">
          <img src="/mark.svg" alt="" />
          QEMU Profile
        </div>
        <nav>
          {items.map((item) => (
            <button
              key={item.id}
              aria-current={tab === item.id ? "page" : undefined}
              onClick={() => host.nav(item.id)}
            >
              <item.icon size={18} />
              {item.title}
              {item.id === "library" && <span>{machines.length}</span>}
            </button>
          ))}
        </nav>
        <div className="spacer" />
        {env && (
          <div className="host-summary">
            <div className="line">
              <Server size={16} />
              <b>本地主机</b>
              <button
                title="刷新主机信息"
                className="icon"
                onClick={() => host.inspect()}
              >
                <RefreshCw size={13} />
              </button>
            </div>
            <small>
              {env.platform === "windows" ? "Windows" : env.platform} ·{" "}
              {env.cpus} 逻辑核心
            </small>
            <div className="meter">
              <div style={{ width: percent + "%" }} />
            </div>
            <div className="line">
              <small>
                内存 {(env.usedMemory / 2 ** 30).toFixed(1)} /{" "}
                {(env.totalMemory / 2 ** 30).toFixed(0)} GB
              </small>
              <small>{percent}%</small>
            </div>
          </div>
        )}
        <div className="version">
          <i className={env?.qemu ? "ok" : ""} />
          {env?.qemu ? "QEMU 可用" : "检查运行环境"}
          <span>v0.2.0</span>
        </div>
      </aside>
      <main key={selected || tab}>
        <header>
          <div className="breadcrumb">
            <MonitorCog size={16} /> 本机 <ChevronRight size={14} />
            <button onClick={() => host.nav(tab)}>
              {items.find((x) => x.id === tab)?.title}
            </button>
            {m && (
              <>
                <ChevronRight size={14} />
                <strong>{m.name}</strong>
              </>
            )}
          </div>
          <div className="line">
            {!state.modal && state.working && <small>{state.working}…</small>}
            <button
              className="icon"
              title="刷新状态"
              aria-label="刷新状态"
              disabled={state.refreshing}
              onClick={() => void host.refresh()}
            >
              <RefreshCw className={state.refreshing ? "spin" : ""} size={16} />
            </button>
            <span className="sep" />
            <button
              className="btn"
              disabled={!!state.working}
              onClick={() => void host.importFile()}
            >
              <FolderInput size={16} />
              导入配置
            </button>
            <button
              className="btn primary"
              disabled={!state.presets.length || !!state.working}
              onClick={() => host.choose()}
            >
              <Plus size={17} />
              新建虚拟机
            </button>
          </div>
        </header>
        <section className="content">
          {state.connectionError && <Notice text={state.connectionError} />}
          {state.error && !state.modal && (
            <Notice text={state.error} close={() => host.clearError()} />
          )}
          {warnings.map((w, i) => (
            <Notice text={w} key={i} />
          ))}
          {tab === "library" ? (
            m ? (
              <Details {...props} m={m} />
            ) : (
              <LibraryView {...props} />
            )
          ) : tab === "presets" ? (
            <>
              <h1>预设库</h1>
              <p>以预设为起点，创建独立配置。磁盘在首次安装或启动时创建。</p>
              <Presets {...props} />
            </>
          ) : (
            <Environment {...props} />
          )}
        </section>
      </main>
      {state.modal && <Dialogs {...props} modal={state.modal} />}
      {message && (
        <div className="toast" role="status">
          <CircleCheck size={17} />
          {message}
        </div>
      )}
    </div>
  );
}

export function Notice({ text, close }: { text: string; close?: () => void }) {
  return (
    <div role="alert" className="notice">
      <AlertCircle size={16} />
      <span>{text}</span>
      {close && (
        <button className="icon" title="关闭" onClick={close}>
          <X size={15} />
        </button>
      )}
    </div>
  );
}
function LibraryView({ host, state }: Props) {
  const {
    report: { machines },
    query,
    filter,
    layout,
  } = state;
  const total = machines.length;
  const online = machines.filter(running).length;
  const off = machines.filter((m) => m.state === "stopped").length;
  const counts = {
    all: total,
    running: online,
    stopped: off,
    issues: total - online - off,
  };
  const { backends, guests } = byRole(filtered(state));
  return (
    <>
      <div className="title-row">
        <h1>虚拟机</h1>
        <div className="line">
          <label className="search">
            <Search size={16} />
            <input
              type="search"
              placeholder="搜索名称或系统"
              aria-label="搜索虚拟机"
              value={query}
              onChange={(e) => host.view({ query: e.target.value })}
            />
          </label>
          <div className="switch">
            {(["grid", "list"] as const).map((v) => (
              <button
                className="icon"
                key={v}
                title={v === "grid" ? "卡片视图" : "列表视图"}
                aria-pressed={layout === v}
                onClick={() => host.view({ layout: v })}
              >
                {v === "grid" ? <LayoutGrid size={16} /> : <List size={17} />}
              </button>
            ))}
          </div>
        </div>
      </div>
      <div className="filters">
        {(["all", "running", "stopped", "issues"] as const).map((k) => (
          <button
            key={k}
            aria-pressed={filter === k}
            onClick={() => host.view({ filter: k })}
          >
            {k !== "all" && <i className={k} />}
            {
              {
                all: "全部",
                running: "运行中",
                stopped: "已停止",
                issues: "待检查",
              }[k]
            }
            <span>{counts[k]}</span>
          </button>
        ))}
      </div>
      {state.loading ? (
        <div className="empty">
          <RefreshCw className="spin" />
          正在读取本机状态…
        </div>
      ) : !total ? (
        <div className="empty">
          <div className="stack">
            <Layers size={34} />
          </div>
          <h2>创建第一台虚拟机</h2>
          <p>导入已有配置，或选择一个预设开始。</p>
          <div className="line">
            <button className="btn" onClick={() => void host.importFile()}>
              <FolderInput size={16} />
              导入配置
            </button>
            <button className="btn primary" onClick={() => host.choose()}>
              选择预设
              <ChevronRight size={15} />
            </button>
          </div>
        </div>
      ) : !backends.length && !guests.length ? (
        <div className="empty">
          <Search />
          没有符合条件的虚拟机
          <button
            className="btn"
            onClick={() => host.view({ query: "", filter: "all" })}
          >
            重置筛选
          </button>
        </div>
      ) : (
        <>
          {backends.length > 0 && (
            <section className="backend-group" aria-label="容器后端">
              <div className="group-heading">
                <h2>容器后端</h2>
                <small>同一时间只能运行一个后端</small>
              </div>
              {backends.map((m) => (
                <BackendRow key={m.id} host={host} state={state} m={m} />
              ))}
            </section>
          )}
          {guests.length > 0 && (
            <section aria-label="工作虚拟机">
              {backends.length > 0 && (
                <div className="group-heading">
                  <h2>工作虚拟机</h2>
                </div>
              )}
              <div className={"machines " + layout}>
                {guests.map((m) => (
                  <MachineCard
                    key={m.id}
                    host={host}
                    m={m}
                    job={state.jobs[m.id]}
                    list={layout === "list"}
                  />
                ))}
              </div>
            </section>
          )}
        </>
      )}
    </>
  );
}

function MachineCard({
  host,
  m,
  job,
  list,
}: {
  host: Library;
  m: Machine;
  job?: string;
  list: boolean;
}) {
  const action = primary(m);
  const detail = () => host.nav("library", m.id);
  return (
    <article className="machine">
      {!list && (
        <button
          className="cover"
          aria-label={"查看 " + m.name}
          onClick={detail}
        >
          <Preview host={host} m={m} />
          <span className="cover-tag">
            {!m.graphical ? <Terminal size={12} /> : <Monitor size={12} />}
            {osName(m.os)}
          </span>
          <span className="pop">
            <ArrowUpRight size={16} />
          </span>
        </button>
      )}
      {list && (
        <button
          className={"os-icon " + m.os}
          onClick={detail}
          title={osName(m.os)}
        >
          <Logo os={m.os} size={21} />
        </button>
      )}
      <div className="info">
        <div className="line">
          <button className="name" title={m.name} onClick={detail}>
            {m.name}
          </button>
          <Badge m={m} job={job} />
        </div>
        <div className="spec">
          <span>
            <Cpu />
            {m.cpus} 核
          </span>
          <span>
            <MemoryStick />
            {memory(m.memory)}
          </span>
          {m.accelerator ? (
            <span>
              <Activity />
              {m.accelerator.toUpperCase()}
            </span>
          ) : (
            <span>
              <HardDrive />
              {m.diskPresent ? "已有磁盘" : "未安装"}
            </span>
          )}
        </div>
      </div>
      <div className="card-footer">
        <small>
          {m.busy ? (
            <>
              <LockKeyhole />
              使用中
            </>
          ) : !m.managed ? (
            <>
              <ShieldCheck />
              只读发现
            </>
          ) : m.dedicated ? (
            <>
              <LockKeyhole />
              专用
            </>
          ) : (
            <>
              <Database />
              {m.diskSize || "本地配置"}
            </>
          )}
        </small>
        {m.managed && (
          <button
            className={action === "stop" ? "text stop" : "text"}
            disabled={!!job || unsafeState(m)}
            onClick={() => host.confirm(m, action)}
          >
            {action === "stop" ? <Power /> : <Play />}
            {actions[action]}
          </button>
        )}
        <button className="text details" onClick={detail}>
          {m.screenAvailable ? "查看画面" : "详情"}
          <ChevronRight />
        </button>
      </div>
    </article>
  );
}

function Details({ host, state, m }: Props & { m: Machine }) {
  const job = state.jobs[m.id];
  const backend = m.engine === "alpine";
  const native = m.nativeLifecycle || m.engine === "disk";
  const interrupted =
    native &&
    (m.state === "recovery-required" || m.state === "runtime-uncertain") &&
    !!m.pid &&
    !!m.qmpReady &&
    m.testOwner === "absent" &&
    (m.launcherOwner === "owner-exited" ||
      (m.launcherOwner === "absent" && !m.busy));
  const action = interrupted ? "stop" : primary(m);
  const verification =
    state.verified?.id === m.id &&
    state.verified.launch === m.launch &&
    m.state === "ready"
      ? state.verified
      : null;
  const other = otherBackend(state, m);
  return (
    <>
      <button className="back" onClick={() => host.nav("library")}>
        <ArrowLeft size={15} />
        返回虚拟机
      </button>
      <div className="title-row wrap">
        <div className="line detail-identity">
          {backend && <BackendMark />}
          <div>
            {backend && <small>容器后端 · Alpine Linux</small>}
            <div className="line">
              <h1>{m.name}</h1>
              <Badge m={m} job={job} />
            </div>
          </div>
        </div>
        <div className="line wrap">
          {m.managed ? (
            <>
              <button
                className="btn"
                disabled={!!job || m.busy || m.state !== "stopped"}
                onClick={() => void host.edit(m)}
              >
                <Pencil size={14} />
                编辑配置
              </button>
              {native &&
                m.state === "stopped" &&
                ((m.engine === "disk" && m.diskPresent) ||
                  (m.engine === "work" && !m.diskPresent)) && (
                  <button
                    className="btn"
                    disabled={!!job || m.busy}
                    onClick={() => host.clone(m)}
                  >
                    <Layers size={15} />
                    {m.engine === "disk" ? "克隆" : "从模板克隆"}
                  </button>
                )}
              {native &&
                (m.state === "recovery-required" ||
                  m.testOwner === "owner-exited" ||
                  m.launcherOwner === "owner-exited" ||
                  (m.state === "stopped" && m.launch)) &&
                (!m.pid ||
                  (m.qmpReady &&
                    (m.testOwner === "owner-exited" ||
                      (m.state === "ready" &&
                        m.launcherOwner === "owner-exited")))) && (
                  <button
                    className="btn"
                    disabled={!!job}
                    onClick={() => host.confirm(m, "recover")}
                  >
                    <RefreshCw size={15} />
                    恢复
                  </button>
                )}
              {running(m) && (
                <button
                  className="btn"
                  disabled={!!job || unsafeState(m)}
                  onClick={() => host.confirm(m, "restart")}
                >
                  <RotateCcw size={15} />
                  重启
                </button>
              )}
              <button
                className="btn primary"
                disabled={!!job || !!other || (!interrupted && unsafeState(m))}
                onClick={() => host.confirm(m, action)}
              >
                {action === "stop" ? <Power size={15} /> : <Play size={15} />}
                {actions[action]}
              </button>
              {native &&
                (running(m) ||
                  interrupted ||
                  (!!m.pid && !!m.launch && m.qmpReady === false)) && (
                  <button
                    className="btn danger"
                    disabled={!!job || (m.busy && !interrupted)}
                    onClick={() => host.confirm(m, "quit")}
                  >
                    <Square size={14} />
                    强制退出
                  </button>
                )}
            </>
          ) : (
            <button className="btn" onClick={() => void host.importFile()}>
              <FolderInput size={15} />
              关联已有配置
            </button>
          )}
        </div>
      </div>
      {!m.managed && (
        <p className="hint">
          {backend
            ? "已发现本机的 Alpine Docker 后端。关联同名的原配置后即可管理，已有磁盘会保留。"
            : "此实例由本机注册表发现。导入相同状态目录的原配置后即可管理，无需重装。"}
        </p>
      )}
      {other && (
        <Notice
          text={other.name + " 正在占用容器后端。待它停止后才能启用当前配置。"}
        />
      )}
      {m.detail && <Notice text={m.detail} />}
      {m.managed && !native && (
        <p className="hint">
          {backend
            ? "此后端需要兼容运行时、Python、Bash 和 gvproxy。"
            : "此运行时的启停需要 Python 与配套程序。"}
        </p>
      )}
      {m.warnings.map((w) => (
        <Notice key={w} text={w} />
      ))}
      <div className="details-layout">
        {backend ? (
          <BackendConnections host={host} m={m} />
        ) : (
          <div className="panel screen">
            <div className="panel-head">
              <Monitor size={17} />
              虚拟机画面<small>只读</small>
            </div>
            <Preview m={m} host={host} large />
          </div>
        )}
        <div className="panel">
          <div className="panel-head">
            <Cpu size={17} />
            {backend ? "虚拟机资源" : "硬件与状态"}
          </div>
          <dl>
            {[
              ["客户机", backend ? "Alpine Linux" : osName(m.os)],
              [
                backend && !m.managed ? "默认处理器" : "处理器",
                m.cpus + " vCPU",
              ],
              [backend && !m.managed ? "默认内存" : "内存", memory(m.memory)],
              [
                "磁盘",
                m.diskPresent
                  ? backend && m.managed && m.diskSize
                    ? m.diskSize
                    : "已就绪"
                  : "未创建",
              ],
              [
                backend && m.accelerator === "auto" ? "加速策略" : "加速器",
                m.accelerator === "auto"
                  ? "自动"
                  : (m.accelerator?.toUpperCase() ?? "未知"),
              ],
              ["进程", m.pid ?? "—"],
              backend
                ? ["后端操作", job ?? (m.busy ? "进行中" : "无")]
                : [
                    "任务占用",
                    m.occupancy
                      ? {
                          idle: "无活动租约",
                          leased: "使用中",
                          reserved: "专用环境",
                          unknown: "待核实",
                        }[m.occupancy]
                      : m.busy
                        ? "使用中"
                        : "无活动租约",
                  ],
              [
                "管理方式",
                m.managed ? (native ? "Rust 原生" : "兼容运行时") : "只读发现",
              ],
            ].map(([k, v]) => (
              <div key={k}>
                <dt>{k}</dt>
                <dd>{v}</dd>
              </div>
            ))}
          </dl>
        </div>
      </div>
      {backend ? (
        <div className="backend-footer">
          <small>
            此虚拟机为 Docker 和 Testcontainers
            提供服务。同一时间只能运行一个容器后端。
          </small>
          <small className="mono">ID · {m.id}</small>
        </div>
      ) : (
        <div className="panel services">
          <div className="panel-head">
            <Activity size={17} />
            服务与连接
            {m.managed && native && (
              <button
                className="text"
                disabled={!!state.working}
                onClick={() => void host.plan(m)}
              >
                <Terminal />
                启动计划
              </button>
            )}
            {m.nativeLifecycle && m.sshPort && m.state === "ready" && (
              <button
                className="text"
                disabled={!!state.working || !!job || m.busy}
                onClick={() => void host.health(m)}
              >
                <ShieldCheck />
                {state.working === "核验服务" ? "核验中…" : "核验服务"}
              </button>
            )}
            {m.diskPresent && (
              <button className="text" onClick={() => void host.showLog(m)}>
                <FileText />
                查看日志
              </button>
            )}
          </div>
          <div className="service-row">
            {m.sshPort && (
              <Service
                name="SSH"
                port={m.sshPort}
                ok={m.sshReady}
                status={m.sshStatus}
              />
            )}
            {m.servicePort && (
              <Service
                name="Appium 本机转发"
                port={m.servicePort}
                ok={m.serviceReady}
                status={m.serviceStatus}
              />
            )}
            <Service
              name="QMP"
              port={null}
              status={m.qmpReady ? "ready" : undefined}
              ok={m.qmpReady ?? (m.screenAvailable ? true : null)}
            />
            <small className="mono">ID · {m.id}</small>
          </div>
          {verification && (
            <div className="line verified">
              <ShieldCheck size={15} />
              <span>
                客户机核验 ·{" "}
                {new Date(verification.at).toLocaleTimeString("zh-CN", {
                  hour12: false,
                })}
              </span>
              <strong>SSH 身份已确认</strong>
              {m.servicePort && (
                <strong>Appium · {serviceText[verification.service]}</strong>
              )}
            </div>
          )}
        </div>
      )}
    </>
  );
}
function Service({
  name,
  ok,
  port,
  status,
}: {
  name: string;
  status?: Machine["sshStatus"];
  ok: boolean | null;
  port: number | null;
}) {
  return (
    <div className="line service">
      <i className={ok === true ? "ok" : ok === false ? "issues" : ""} />
      <strong>{name}</strong>
      <small>
        {port ? ":" + port : "本地套接字"} ·{" "}
        {status
          ? serviceText[status]
          : ok === true
            ? "可连接"
            : ok === false
              ? "未响应"
              : "未探测"}
      </small>
    </div>
  );
}
const descriptions: Record<string, string> = {
  ubuntu: "Cloud-init 云镜像 · 无桌面",
  windows: "ISO 无人值守安装",
  "ubuntu-virgl-whpx": "OpenGL 图形加速 · WHPX",
  "macos-kvm": "Intel 客户机 · Linux",
  "macos-reims-whpx": "Intel 客户机 · Windows",
  alpine: "为本机提供 Docker API 和 Testcontainers 运行环境",
  disk: "已有磁盘、ISO 或空白磁盘",
};
const platform = (p: Preset) => p.id.split("-")[0];
export function Presets({ host, state }: Props) {
  const { backends, guests } = byRole(state.presets);
  const option = (p: Preset) => {
    const supported = !p.host || p.host === state.env?.platform;
    return (
      <button
        key={p.id}
        className={p.engine === "alpine" ? "preset backend-preset" : "preset"}
        disabled={!supported || !!state.working}
        onClick={() => void host.create(p)}
      >
        {p.engine === "alpine" ? (
          <BackendMark />
        ) : (
          <div className={"os-icon " + platform(p)}>
            <Logo os={platform(p)} size={23} />
          </div>
        )}
        <div>
          <b>{p.label}</b>
          <small>
            {supported ? descriptions[p.id] : "仅支持 " + p.host + " 宿主机"}
          </small>
        </div>
        <ChevronRight size={15} />
      </button>
    );
  };
  return (
    <>
      {guests.length > 0 && (
        <section aria-label="工作虚拟机预设">
          <div className="group-heading">
            <h3>工作虚拟机</h3>
          </div>
          <div className="preset-grid">{guests.map(option)}</div>
        </section>
      )}
      {backends.length > 0 && (
        <section className="backend-presets" aria-label="容器后端预设">
          <div className="group-heading">
            <h3>容器后端</h3>
            <small>同一时间只能运行一个后端</small>
          </div>
          {backends.map(option)}
        </section>
      )}
    </>
  );
}
function Environment({ host, state: { env } }: Props) {
  return (
    <>
      <div className="title-row">
        <h1>运行环境</h1>
        <button className="btn" onClick={() => host.inspect()}>
          <RefreshCw size={15} />
          重新检测
        </button>
      </div>
      {env ? (
        <div className="panel env">
          <div className="panel-head">
            <Server size={17} />
            本机依赖
          </div>
          {(
            [
              [
                "QEMU",
                "qemu-system-x86_64 · 支持的后端 " +
                  env.accelerators.join(" / ").toUpperCase(),
                env.qemu,
              ],
              ["qemu-img", "创建虚拟磁盘与增量盘", env.imageTool],
              [
                "兼容运行时",
                "自动安装、特殊运行时与 Alpine Docker",
                env.runtime,
              ],
              ["Python", "安装、macOS、VirGL、Alpine 和旧版命令", env.python],
              ["Bash", "Alpine Docker 脚本", env.bash],
            ] as const
          ).map(([title, detail, ok]) => (
            <div className="dependency" key={title}>
              <b>{title}</b>
              <small>{detail}</small>
              <span className={ok ? "positive" : ""}>
                {ok ? <Check size={16} /> : <CircleHelp size={16} />}
                {ok ? "可用" : "未检测到"}
              </span>
            </div>
          ))}
          <div className="dependency">
            <b>配置目录</b>
            <small className="mono">{env.home}</small>
          </div>
        </div>
      ) : (
        <p>正在读取运行环境…</p>
      )}
      <p>
        已安装的普通 Windows 和 Ubuntu 工作机使用 Rust 原生管理，无需 Python 或
        Bash。后端列表来自 QEMU 的编译选项。实际加速能力取决于硬件和系统设置。
      </p>
    </>
  );
}

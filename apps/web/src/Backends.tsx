import {
  ArrowRight,
  ChevronRight,
  Copy,
  EthernetPort,
  LockKeyhole,
  Network,
  Play,
  Power,
  ShieldCheck,
  Terminal,
} from "lucide-react";
import type { Machine } from "./api";
import type { Props } from "./App";
import {
  actions,
  backendAddress,
  otherBackend,
  portStatus,
  primary,
  serviceText,
  unsafeState,
  type Library,
} from "./host";
import { Badge, Logo } from "./visuals";

export function BackendMark() {
  return (
    <span className="backend-mark" aria-hidden="true">
      <Logo os="alpine" size={33} />
    </span>
  );
}

type BackendProps = Props & { m: Machine };

function Endpoint({
  host,
  m,
  docker,
  compact = false,
}: {
  host: Library;
  m: Machine;
  docker: boolean;
  compact?: boolean;
}) {
  const label = docker ? "Docker API" : "SSH";
  const port = docker ? m.servicePort : m.sshPort;
  const ready = docker ? m.serviceReady : m.sshReady;
  const address = port ? backendAddress(port, docker && !compact) : null;
  const probe = docker ? m.serviceStatus : m.sshStatus;
  const status = probe ? serviceText[probe] : portStatus(ready, docker);
  return (
    <div className={compact ? "endpoint compact" : "endpoint"}>
      {!compact &&
        (docker ? <EthernetPort size={20} /> : <Terminal size={20} />)}
      <div>
        <div className="endpoint-label">
          <b>{label}</b>
          <span
            className={
              ready === true ? "positive" : ready === false ? "offline" : ""
            }
          >
            <i />
            {status}
          </span>
        </div>
        <code>{address ?? "未配置"}</code>
      </div>
      {!compact && address && (
        <button
          className="icon"
          title={"复制 " + label + " 地址"}
          onClick={() => void host.copyAddress(address)}
        >
          <Copy size={16} />
        </button>
      )}
    </div>
  );
}

export function BackendRow({ host, state, m }: BackendProps) {
  const action = primary(m);
  const job = state.jobs[m.id];
  const other = otherBackend(state, m);
  const detail = () => host.nav("library", m.id);
  return (
    <article className="backend-row" aria-label={m.name}>
      <div className="backend-identity line">
        <BackendMark />
        <div>
          <div className="line">
            <button className="name" title={m.name} onClick={detail}>
              {m.name}
            </button>
            <Badge m={m} job={job} />
          </div>
          <small>
            {other ? (
              <>
                <LockKeyhole size={12} />
                {other.name} 占用中
              </>
            ) : m.busy ? (
              <>
                <LockKeyhole size={12} />
                后端操作中
              </>
            ) : !m.managed ? (
              <>
                <ShieldCheck size={13} />
                只读发现 · 默认端口
              </>
            ) : (
              "Alpine Linux · Docker 与 Testcontainers"
            )}
          </small>
        </div>
      </div>
      <Endpoint host={host} m={m} docker compact />
      <Endpoint host={host} m={m} docker={false} compact />
      <div className="backend-actions line">
        {m.managed && (
          <button
            className={action === "stop" ? "text stop" : "text"}
            disabled={!!job || !!other || unsafeState(m)}
            onClick={() => host.confirm(m, action)}
          >
            {action === "stop" ? <Power /> : <Play />}
            {actions[action]}
          </button>
        )}
        <button className="btn" onClick={detail}>
          {m.managed ? "管理后端" : "查看后端"}
          <ChevronRight size={14} />
        </button>
      </div>
    </article>
  );
}

export function BackendConnections({ host, m }: { host: Library; m: Machine }) {
  const network = m.alpineNetwork;
  return (
    <div className="panel backend-services">
      <div className="panel-head">
        <Network size={17} />
        本机连接
        {!m.managed && <small>默认端口</small>}
      </div>
      <Endpoint host={host} m={m} docker />
      <Endpoint host={host} m={m} docker={false} />
      {network && (
        <div className="backend-network">
          <div className="panel-head">
            <EthernetPort size={17} />
            端口配置
            <small>TCP</small>
          </div>
          <div className="port-line">
            <span>Testcontainers 端口池</span>
            <code>
              {network.testcontainersStart} – {network.testcontainersEnd}
            </code>
          </div>
          <div className="port-line">
            <span>
              端口映射<small>本机 → 客户机</small>
            </span>
            <div className="forwards">
              {network.forwards.length ? (
                network.forwards.map(([from, to]) => (
                  <code key={from} title={"本机 " + from + " → 客户机 " + to}>
                    {from}
                    <ArrowRight size={12} aria-label="转发到" />
                    {to}
                  </code>
                ))
              ) : (
                <small>未配置</small>
              )}
            </div>
          </div>
        </div>
      )}
      <p className="backend-note">
        {m.managed
          ? "Docker API 通过 /_ping 检查健康状态。SSH 仅检查协议横幅。"
          : "导入原 .profile 后可确认连接地址、端口池和映射规则。"}
      </p>
    </div>
  );
}

import { useEffect, useRef } from "react";
import {
  ArrowRight,
  Check,
  Code2,
  FolderOpen,
  Hash,
  SlidersHorizontal,
  X,
} from "lucide-react";
import { type Props, Presets, Notice } from "./App";
import {
  actions,
  type Editor,
  type State,
  memory,
  otherBackend,
  osName,
  primary,
} from "./host";
import type { PickKind } from "./api";

export function Dialogs({
  host,
  state,
  modal,
}: Props & { modal: NonNullable<State["modal"]> }) {
  const ref = useRef<HTMLDialogElement>(null);
  const working = state.working;
  const saving = working === "保存配置";
  const clone = modal.kind === "clone" ? modal : null;
  useEffect(() => {
    const node = ref.current!;
    node.showModal();
    return () => node.close();
  }, []);
  const title =
    modal.kind === "clone"
      ? "克隆 · " + modal.machine.name
      : modal.kind === "report"
        ? modal.title
        : modal.kind === "choose"
          ? "选择预设"
          : modal.kind === "editor"
            ? modal.value.review
              ? "确认配置"
              : modal.value.source
            : modal.kind === "confirm"
              ? actions[modal.action] + " " + modal.machine.name
              : modal.title + " · QEMU 日志";
  const confirm = modal.kind === "confirm" && modal;
  const blocker = confirm && otherBackend(state, confirm.machine);
  return (
    <dialog
      aria-labelledby="title"
      className={confirm || clone ? "compact" : ""}
      ref={ref}
      onCancel={(e) => {
        e.preventDefault();
        if (!saving) host.dismiss();
      }}
    >
      <div className="dialog-head">
        <h2 id="title">{title}</h2>
        <button
          className="icon"
          title="关闭"
          disabled={saving}
          onClick={() => host.dismiss()}
        >
          <X size={19} />
        </button>
      </div>
      {modal.kind === "choose" && (
        <div className="dialog-body">
          <p>可创建工作虚拟机或容器后端。保存配置不会启动虚拟机。</p>
          <Presets host={host} state={state} />
        </div>
      )}
      {modal.kind === "editor" && (
        <EditorPage host={host} state={state} e={modal.value} />
      )}
      {modal.kind === "report" && <pre className="log">{modal.text}</pre>}
      {clone && (
        <div className="dialog-body clone-dialog">
          {clone.machine.engine === "disk" ? (
            <>
              <label>
                新虚拟机名称
                <input
                  value={clone.options.target}
                  onChange={(e) =>
                    host.cloneOptions({ target: e.target.value })
                  }
                />
              </label>
              <label>
                磁盘模式
                <select
                  value={clone.options.mode}
                  onChange={(e) =>
                    host.cloneOptions({
                      mode: e.target.value === "linked" ? "linked" : "full",
                    })
                  }
                >
                  <option value="full">完整复制 · 独立 QCOW2</option>
                  <option value="linked">增量克隆 · 共享原始底盘</option>
                </select>
              </label>
              <p>
                仅复制已停止的磁盘。客户机内部的账户和数据将保留，联网使用前请重置系统身份。增量克隆需要保持原始底盘不变。
              </p>
            </>
          ) : (
            <>
              <p>
                将为当前配置创建新磁盘。仅选择已审核、清除旧身份和用户数据的只读模板，首次启动时再验收。
              </p>
              <button
                className="btn"
                onClick={() => void host.cloneFile("template")}
              >
                <FolderOpen size={15} />
                选择模板目录
              </button>
              <small>{clone.options.template}</small>
              {clone.machine.os === "windows" && (
                <>
                  <button
                    className="btn"
                    onClick={() => void host.cloneFile("adapter")}
                  >
                    <FolderOpen size={15} />
                    选择可信离线初始化程序
                  </button>
                  <small>{clone.options.adapter}</small>
                  <p>确认后将在宿主机执行此程序。</p>
                </>
              )}
            </>
          )}
        </div>
      )}
      {modal.kind === "log" && (
        <pre className="log">{modal.text || "暂无日志。"}</pre>
      )}
      {confirm && (
        <div className="dialog-body">
          {blocker && (
            <Notice
              text={blocker.name + " 正在占用容器后端。请先停止该后端。"}
            />
          )}
          <p>
            {confirm.machine.engine === "alpine" &&
            ["stop", "restart"].includes(confirm.action)
              ? "这会中断该后端上的容器和 Testcontainers 任务。请确认没有其他任务正在使用它。"
              : {
                  start:
                    "将使用本地配置启动虚拟机。请确认配置中的镜像、程序和启动参数可信。",
                  install:
                    "将创建磁盘并进行安装。请确认镜像、校验值与初始化脚本可信。此过程可能需要较长时间。",
                  stop: "将请求客户机正常关机。请先保存工作。",
                  restart: "将先正常关机，确认进程退出后再启动。",
                  recover:
                    "会检查进程、端口、磁盘交接和租约。仅回收已退出的实例记录与已确认结束的任务，保留待取回的报告。不会强制关机。",
                  quit: "将立即结束虚拟机，未保存的更改可能丢失。仅在正常关机无效时使用。",
                }[confirm.action]}
          </p>
          {confirm.machine.engine === "work" &&
            (confirm.action === "install" ||
              (!confirm.machine.nativeLifecycle &&
                confirm.action === "start")) && (
              <div className="requirements">
                <button
                  className="btn"
                  disabled={!!working}
                  onClick={() => void host.requirements()}
                >
                  <FolderOpen size={15} />
                  选择运行要求（可选）
                </button>
                <small>
                  {confirm.requirements ??
                    "VirGL 安装需要配套的运行要求 JSON。"}
                </small>
              </div>
            )}
        </div>
      )}
      {state.error && (
        <Notice text={state.error} close={() => host.clearError()} />
      )}
      {clone && (
        <footer>
          <button className="btn" onClick={() => host.dismiss()}>
            取消
          </button>
          <button
            className="btn primary"
            onClick={() => void host.submitClone()}
            disabled={
              !!working ||
              (clone.machine.engine === "disk"
                ? !clone.options.target.trim()
                : !clone.options.template ||
                  (clone.machine.os === "windows" && !clone.options.adapter))
            }
          >
            确认克隆
          </button>
        </footer>
      )}
      {confirm && (
        <footer>
          <button className="btn" onClick={() => host.dismiss()}>
            取消
          </button>
          <button
            className={
              "btn primary " + (confirm.action === "quit" ? "destructive" : "")
            }
            disabled={!!working || !!blocker}
            onClick={() => void host.execute()}
          >
            确认{actions[confirm.action]}
          </button>
        </footer>
      )}
      {modal.kind === "editor" && (
        <EditorFooter host={host} state={state} e={modal.value} />
      )}
    </dialog>
  );
}
type EditProps = Props & { e: Editor };

function EditorFooter({ host, state, e }: EditProps) {
  const busy = !!state.working;
  const m = e.review;
  const blocker = m && otherBackend(state, m);
  return (
    <footer>
      <button
        className="text"
        disabled={busy}
        onClick={() =>
          m ? host.setEditor({ ...e, review: undefined }) : host.dismiss()
        }
      >
        {m ? "返回修改" : "取消"}
      </button>
      <div className="spacer" />
      {busy && <small role="status">{state.working}…</small>}
      {!m ? (
        <button
          className="btn primary"
          disabled={busy}
          onClick={() => void host.review(e)}
        >
          检查配置
          <ArrowRight size={15} />
        </button>
      ) : (
        <>
          {!e.edit && !m.diskPresent && !blocker && (
            <button
              className="btn"
              disabled={busy}
              onClick={() => void host.save(e, true)}
            >
              保存并{actions[primary(m)]}
            </button>
          )}
          <button
            className="btn primary"
            disabled={busy}
            onClick={() => void host.save(e)}
          >
            <Check size={16} />
            保存配置
          </button>
        </>
      )}
    </footer>
  );
}
function EditorPage({ host, state, e }: EditProps) {
  const m = e.review;
  if (m)
    return (
      <div className="dialog-body">
        <p>配置将保存在本机，源文件和已有磁盘保持不变。</p>
        <dl className="review">
          {[
            ["名称", m.name],
            ["系统", osName(m.os)],
            ["用途", m.engine === "alpine" ? "容器后端" : null],
            [
              "硬件",
              m.cpus +
                " vCPU · " +
                memory(m.memory) +
                " · " +
                (m.accelerator?.toUpperCase() ?? "默认"),
            ],
            [
              "存储",
              m.diskPresent
                ? "复用现有磁盘"
                : e.doc.data.disk_image
                  ? "使用独立增量盘"
                  : m.diskSize,
            ],
            ["SSH", m.sshPort],
            ["Docker API", m.engine === "alpine" ? m.servicePort : null],
            [
              "Testcontainers 端口池",
              m.alpineNetwork
                ? m.alpineNetwork.testcontainersStart +
                  " – " +
                  m.alpineNetwork.testcontainersEnd
                : null,
            ],
            ["QMP", m.qmpPort],
            ["状态目录", e.doc.data.state_dir],
          ].map(([k, v]) =>
            v ? (
              <div key={String(k)}>
                <dt>{String(k)}</dt>
                <dd>{String(v)}</dd>
              </div>
            ) : null,
          )}
        </dl>
        {m.warnings.map((w) => (
          <Notice key={w} text={w} />
        ))}
        <details>
          <summary>完整配置</summary>
          <pre>{JSON.stringify(e.doc.data, null, 2)}</pre>
        </details>
      </div>
    );
  return (
    <div className="dialog-body">
      <div className="editor-tools">
        <span>
          {e.doc.engine === "alpine" ? "容器后端 · Alpine Linux" : "基本设置"}
        </span>
        <button
          className="text"
          disabled={!!state.working}
          onClick={() => host.toggleRaw(e)}
        >
          {e.raw === null ? (
            <>
              <Code2 />
              编辑 JSON
            </>
          ) : (
            <>
              <SlidersHorizontal />
              表单模式
            </>
          )}
        </button>
      </div>
      <fieldset disabled={!!state.working}>
        {e.raw !== null ? (
          <textarea
            aria-label="原始 JSON"
            className="mono"
            spellCheck={false}
            value={e.raw}
            onChange={(event) =>
              host.setEditor({ ...e, raw: event.target.value })
            }
          />
        ) : (
          <Fields host={host} state={state} e={e} />
        )}
      </fieldset>
    </div>
  );
}
function Fields({ host, e }: EditProps) {
  const { engine, data: d } = e.doc;
  const alpine = engine === "alpine";
  const work = engine === "work";
  const disk = engine === "disk";
  const val = (k: string) => String(d[k] ?? "");
  const update = (k: string, v: unknown) => host.change(e, k, v);
  const input = (
    label: string,
    key: string,
    options: {
      wide?: boolean;
      numeric?: boolean;
      disabled?: boolean;
      file?: PickKind;
      placeholder?: string;
      optional?: boolean;
    } = {},
  ) => (
    <label className={options.wide || options.file ? "wide" : ""}>
      <span>{label}</span>
      <div className="input-wrap">
        <input
          aria-label={label}
          type={options.numeric ? "number" : "text"}
          disabled={options.disabled}
          value={val(key)}
          placeholder={options.placeholder}
          onChange={(event) => {
            const v = event.target.value;
            update(
              key,
              !v && options.optional
                ? undefined
                : options.numeric && !alpine && v
                  ? Number(v)
                  : v,
            );
          }}
        />
        {options.file && (
          <button
            className="icon"
            type="button"
            disabled={options.disabled}
            title={"选择" + label}
            onClick={() => void host.pick(e, key, options.file!)}
          >
            <FolderOpen size={16} />
          </button>
        )}
      </div>
    </label>
  );
  const select = (label: string, key: string, values: string[]) => (
    <label>
      <span>{label}</span>
      <select
        value={val(key)}
        onChange={(event) => update(key, event.target.value)}
      >
        {values.map((value) => (
          <option key={value} value={value}>
            {value.toUpperCase()}
          </option>
        ))}
      </select>
    </label>
  );
  const medium = d.os === "ubuntu" ? "base_image" : "installer_iso";
  return (
    <div className="form-grid">
      {input("虚拟机名称", alpine ? "VM_NAME" : "name", {
        wide: true,
        disabled: !!e.edit && !work,
      })}
      {input("处理器（核）", alpine ? "VM_CPUS" : "cpus", { numeric: true })}
      {input("内存（MiB）", alpine ? "VM_MEMORY" : "memory", { numeric: true })}
      {input("磁盘大小", alpine ? "VM_DISK_SIZE" : "disk_size", {
        placeholder: "64G",
      })}
      {disk ? (
        select("加速器", "accelerator", ["tcg", "whpx", "kvm"])
      ) : alpine ? (
        select("加速策略", "VM_ACCELERATOR", ["auto", "tcg", "kvm", "whpx"])
      ) : (
        <label>
          <span>显示设备</span>
          <select
            disabled={d.os === "macos" || d.qemu_runtime === "virgl-whpx"}
            value={String(d.graphical ?? d.os === "windows")}
            onChange={(event) =>
              update("graphical", event.target.value === "true")
            }
          >
            <option value="true">图形界面</option>
            <option value="false">无桌面</option>
          </select>
        </label>
      )}
      {work &&
        input("状态目录", "state_dir", { wide: true, disabled: !!e.edit })}
      {disk && (
        <>
          <h3>启动介质</h3>
          {input("已有磁盘（可选）", "disk_image", {
            file: "image",
            optional: true,
            placeholder: "选择 QCOW2 或 RAW 镜像",
          })}
          {d.disk_image ? select("原盘格式", "format", ["qcow2", "raw"]) : null}
          {input("启动 ISO（可选）", "installer_iso", {
            file: "iso",
            optional: true,
            placeholder: "不挂载光盘",
          })}
          <small className="wide">
            已有磁盘只作为底盘，写入保存在独立增量盘。两项留空将创建空白磁盘。此版本只读显示画面。
          </small>
        </>
      )}
      {work && (
        <>
          <h3>安装介质</h3>
          {input(
            medium === "base_image" ? "Cloud-init 镜像" : "安装镜像",
            medium,
            { file: medium === "base_image" ? "image" : "iso" },
          )}
          <div className="wide hash-label">
            SHA-256
            <button
              className="text"
              disabled={!val(medium)}
              onClick={() => void host.hash(e, val(medium))}
            >
              <Hash />
              计算本地值
            </button>
          </div>
          <div className="wide">
            <input
              aria-label="SHA-256"
              placeholder="请与可信来源提供的值核对"
              value={val("media_sha256")}
              onChange={(event) => update("media_sha256", event.target.value)}
            />
          </div>
          {d.os === "windows" &&
            input("Windows 映像版本", "windows_image", { wide: true })}
          {d.os === "macos" && (
            <small className="wide">
              请在 JSON 模式补齐固件、引导盘、安装参数与 bootstrap 文件。
            </small>
          )}
        </>
      )}
      {!disk && (
        <>
          <h3>{alpine ? "后端连接" : "网络与服务"}</h3>
          {input("SSH 端口", alpine ? "SSH_PORT" : "ssh_port", {
            numeric: true,
          })}
          {alpine &&
            input("Docker 端口", "DOCKER_DAEMON_PORT", { numeric: true })}
          {work &&
            Boolean(d.graphical ?? d.os === "windows") &&
            input("QMP 端口", "qmp_port", { numeric: true })}
          {work && input("SSH 密钥路径", "access_key", { file: "key" })}
          {alpine && (
            <>
              {input("端口映射（本机 → 客户机）", "PORT_FORWARD", {
                wide: true,
                placeholder: "8080:80,3000:3000",
              })}
              <h3>Testcontainers 端口池</h3>
              {input("起始端口", "TESTCONTAINERS_PORT_START", {
                numeric: true,
              })}
              {input("结束端口", "TESTCONTAINERS_PORT_END", {
                placeholder: "auto",
              })}
              <small className="wide">
                结束端口填 auto 时，从起始端口连续分配 128 个端口。
              </small>
            </>
          )}
        </>
      )}
    </div>
  );
}

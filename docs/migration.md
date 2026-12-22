# 从 0.1 到 0.2 的运行时迁移清单

基线为合并 #1 的 0.1，目标版本 0.2.0。原入口相对 `runtime/scripts`，Rust 模块相对 `crates/core/src`。表中未注明的代码都在宿主执行。下文的“原生”指内置管理流程由 Rust 执行。虚拟化、镜像操作、固件及图形系统仍需要相应运行资源。

## 功能与依赖

| 原入口及职责 | 隐式依赖与状态 | 0.2 的实现与状态 | 对照与验收 |
| --- | --- | --- | --- |
| `guest_config.py`、`guest_registry.py` 解析配置、发现及关联 | 配置所在目录、HOME、Windows 路径别名、旧注册表和注册表写锁 | 已迁移。`profile`、`catalog`、`registry` 执行规范化、去重、修订检查与克隆冲突检查。仅有注册记录时只读 | `catalog.rs`、`native.py`、`compatibility.py` |
| `lib.rs` 的 doctor、`compat.rs` 间接调用 `profile-bridge.py` 的 snapshot、screen | Python、Bash、脚本目录、工作目录及 PATH | 已迁移。`lib` 只检查兼容工具文件是否存在，执行 QEMU 和镜像工具探测。`machine`、`native`、`alpine` 和 `qmp` 直接读状态与画面。保留旧桥供旧工具调用 | 脚本目录缺失、混合库、只读注册、已运行客户机、两端实际桌面 |
| `guest_process.py`、`process_identity.py` 的进程、端口、会话 | Windows 作业与句柄、TCP 表，Linux `/proc`、命名空间、信号与外部系统工具 | 已迁移。`platform` 用 Win32 和 Linux 系统接口校验创建身份、监听器与进程存活，隔离后台子进程 | `platform` 单测、`native.py` 的异常退出和 Linux 挂起测试 |
| `guest_lease.py`、`guest_session.py`、`guest_machine.py` 的互斥、借用及保留 | `session.guard`、`test-environment.guard`、`stop.guard`、锁目录、`owner.json`、`dedicated.json`、`QEMU_GUEST_SCOPE` | 已迁移日常管理的准入与归属校验。`lease`、`machine` 和 `work` 共享内核文件锁、持有者证据、原运行代次。原任务调度仍由任务工具发起 | `test-guest-machine`、`test-guest-reuse`、`test-test-environment-ownership`、并发争用和不完整凭据 |
| `guest_recovery.py`、`guest_reconcile.py` 的恢复 | 进程退出、SSH 子进程、客户机 APT、systemd、报告及副作用 | 部分迁移。`work`、`recovery` 可回收已证实退出的运行记录、空闲租约，并对指定 Ubuntu 工作采用原会话的只读 SSH 证据。待取回报告、未知工作、清理不确定时保留现场，按原任务使用 `guest recover` | `test-guest-recovery`、`recovery` 单测、启动中断、跨代与活动子进程拒绝用例 |
| `guest-vm.py` 中的参数生成、`guest_hardware.py`、`guest_qmp.py` | QEMU、固件、参数占位符、私有 AF_UNIX 与旧面板回环 QMP | 普通工作机已迁移。`plan`、`hardware` 生成结构化参数。`endpoint`、`qmp` 关联命令 ID、跳过异步事件、在当前连接校验对端和启动身份 | 新旧参数对照、错 UUID、分帧与事件单测、队列满时的准入与错误 PID 拒绝、两端真实 PNG |
| `guest-vm.py run/stop`、`guest_reuse.py` 的已安装机器启动和验收 | `installation.json`、`installed.json`、`runtime-requirements.json`、私钥、`known_hosts`、OpenSSH 客户端 | 已迁移普通 Windows、Ubuntu。`installation`、`work`、`services` 使用 Rust SSH 客户端执行原客户机验收。改变运行要求、续装保留显式兼容入口 | 实际 Ubuntu 和 Windows 系统、主机密钥不匹配、验收失败回滚、ACPI 重启及旧代次拒绝 |
| 服务与后端状态 | SSH 端口、Appium 转发、Docker API、Alpine 的全局 run 目录 | `services` 原生检查 SSH 横幅、认证和 HTTP 响应。`alpine` 只读观察。SSH、Appium 与 Docker 分别判定，普通刷新不会启用隧道或启动服务 | 分片横幅、无效响应和健康 JSON 单测，真实 Windows Appium，Docker 仅用隔离响应测试 |
| `guest_layers.py`、`guest_clone.py` 及 0.1 原生磁盘 | `qemu-img`、只读底盘、`disk-layer.json`、安装后首次分层、模板和专用离线适配器 | `storage`、`installation`、`clone` 已迁移通用盘完整/增量克隆和工作机模板克隆。为 Ubuntu 克隆补充了最小 CIDATA 介质生成。Windows 模板必须显式选择受信任的原生适配器，既有 Python 适配器仍用 `guest clone` | `test-guest-layers`、底盘摘要、拒绝共享可写盘、损坏的 seed、真实模板和双实例 |
| `whpx_runtime.py` 运行资源选择与构建 | 缓存清单、补丁配方、Python 调用 MSYS2 Bash 和构建工具 | `plan` 已迁移已准备的 WHPX 运行时校验与选择。缺资源会报错，构建仍是独立步骤 | `test-whpx-runtime`、Windows WHPX 启动和分区重置 |
| `guest-vm.py install`、`guest_seed.py`、`windows_image.py` | Python、pycdlib、镜像工具、安装应答文件和平台辅助程序 | 保留至 0.3。`lifecycle` 和 `compat` 明确调用兼容安装器。原生启动不会触发安装、下载或重装 | `test-work-guests`、`test-initialization-snapshot`，本轮未执行完整无人值守安装 |
| `macos_*.py`、`reims_runtime.py`、`virgl_runtime.py`、`prepare-appium-runtime.py` | Python、Shell、GPU、驱动、外部构建系统 | 保留特殊运行时、安装与部署。0.3/0.4 分阶段迁移。已有客户机的 Appium 健康检查已原生化 | 保留原测试，未验证特定硬件 |
| `create-vm.sh`、`start-vm.py`、`stop-vm.py`、`vm_lifecycle.py`、`vm-lifecycle-step.sh` | Python 调用 Bash，依赖 dirname 等 Unix 工具、gvproxy、Go 代理和全局锁 | Alpine 安装与启停保留至 0.4。Go 代理、第三方补丁及驱动继续沿用原技术栈 | `test-vm-state`，没有操作现有容器或 Docker 后端 |
| `status-server.py`、`status.py`、`status_resources.py` | uv、Python、psutil，Windows 资源采集可调用 `collect-resource-metrics.ps1` | 旧 stdio MCP 面板保留至 0.6，CLI 和 GUI 的普通查询独立运行 | `compatibility.py` 验证 MCP stdio 和输出范围 |
| `runtime/templates/guests`、安装应答和验收文件 | 客户机内的 PowerShell、cloud-init、Python、Shell、系统服务 | 计划保留。由客户机自己的系统执行。0.2 不要求宿主具有这些解释器 | Ubuntu 实际 cloud-init 和 Windows 客户机内核验 |

## 数据交接与失败语义

1. `QEMU_PROFILE_HOME`、`QEMU_GUESTS_REGISTRY_DIR`、`QEMU_ALPINE_BASE_DIR` 分别选择配置库、工作机注册表和 Alpine 数据根目录。导入时解析源文件的相对路径，保存私有副本。历史注册记录需匹配规范目录、ID、操作系统和显示模式。旧前台监督实例须由原监督程序关机。
2. 修改时校验配置修订和实例锁，再按启动、测试、停机的顺序获取兼容互斥。`.guard` 文件可以长期存在。目录锁还需检查位置、令牌、阶段、进程创建身份和任务。经过一段时间不会自动解除租约。专用范围不匹配时只能观察。
3. 工作机以 `-S` 启动，先写兼容 `running.json` 和 `native-launch.json`，再通过私有连接检查进程、QMP UUID 与启动名，恢复 CPU 并等待验收。`ready` 指本代启动验收完成。自定义验收只保证指定程序成功退出。SSH、Appium 的当前状态另行报告。
4. 原生启动使用每代独立的 `.qmp` 和保留的 `.qpf` 本地通道。长路径时尝试用户目录下的 `.qemu-guests/qmp` 和 `qpf`。原工作机配置的面板端口仅绑定回环地址。控制命令只走私有通道。旧 v2/v3 记录缺少 Rust 附加字段时，沿用原位置、进程身份和独占套接字验证，无法核实时拒绝。
5. `stop --wait` 和 `restart` 等待正常关机，60 秒超时后保留原代次。显式强退优先发 QMP `quit`。仅在已核实的本地对端响应超时时，才能重新核实归属并通过 Windows 进程句柄或 Linux pidfd 结束该进程。断开的通道、错误 UUID、身份不明或租约冲突均不得据此终止。
6. 首次冷启动按旧 `layer-after-install.json` 标记执行分层。临时日志 `disk-layer.pending.json` 保留中断点，只有文件身份、回执、底盘和链条一致才继续。克隆不会复制运行记录、任务占用或主机密钥。不要移动底盘、删除锁目录或手工伪造安装回执。

## 仍需外部资源的入口

- `QEMU_PROFILE_RUNTIME` 可覆盖程序旁的 `runtime`。开发构建还可查找仓库运行目录。`QEMU_PROFILE_PYTHON` 和 `QEMU_BASH_BINARY` 只控制相应的兼容工具。Windows Git Bash 的 Unix 工具目录仅加入兼容子进程环境。无需安装原插件。
- `QEMU_PROFILE_WHPX_RUNTIME` 指向已准备、含 `runtime.json` 的运行时根目录。未设置时兼容旧配方缓存。QEMU、驱动、固件、介质、SSH 密钥和专业适配器均不随程序包分发。
- `acceptance` 是操作者显式选择的宿主程序。它和 `--specialize` 都可能需要额外依赖，须单独审查。只有明确的兼容入口会启动随包脚本。原生路径发生错误时直接返回错误。
- 0.5 的守护进程和 0.6 的原生 MCP 仍未实现。程序通过共享 Rust `Catalog` 接口协调本机操作。各版本需使用同一个状态目录和注册表。

## 验收范围

自动化入口和复现条件见[开发指南](../DEVELOPMENT.md)。`tests/native.py` 使用真实 QEMU 和合成验收程序测试生命周期事务。`tests/ubuntu.py` 另行验证完整系统、SSH 身份和正常关机。未在普通 CI 中放置任何操作系统镜像、凭据或专用适配器。

### 0.2 本地实测记录

| 环境 | 已通过 | 验证边界 |
| --- | --- | --- |
| Windows x86_64 | 原生 MSVC 构建和严格 Clippy。系统 QEMU 11.1.2 TCG 并发、截图、强退、超时与异常恢复。WebView2 实际窗口、文件选择、全屏、保存和退出存活 | 父测试作业显式继承，验证了窗口和命令退出后的进程存活。外层作业结束后的行为取决于其关闭策略 |
| Linux x86_64 | 在 Windows 上用 Zig 交叉构建，针对 Linux 目标运行严格 Clippy。临时 Ubuntu 24.04 中运行核心测试、解压包 CLI 集成测试和 QEMU 8.2 TCG，覆盖挂起事件循环后的 pidfd 强退。GTK/WebKitGTK 窗口通过独立 Xvfb 和 AT-SPI 操作 | 使用发行版预编译运行库。未验证物理 KVM 或 GPU 加速 |
| 完整 Ubuntu 24.04 客户机 | Windows WHPX 和 Linux TCG 均从只读模板独立克隆，验证 cloud-init 身份、SSH、错误密钥拒绝、正常重启、过期控制请求、截图及关机。Linux 实际桌面关闭后，同一实例仍通过 SSH 核验 | 只用明确指定的干净镜像副本，未验证完整镜像下载及安装编排 |
| 完整 Windows Server 2025 客户机 | Windows WHPX 上用模板专用的外部 Rust 适配器完成原生克隆，验证首次验收、截图、SSH、Appium、重启、旧代次拒绝和正常关机。另用原 Python 适配器创建的独立实例检查日常原生管理 | 专用适配器是本地验证资源，未随包分发。客户机 PowerShell 与 Appium 的运行依赖仍在客户机内 |
| 兼容与无解释器 | 两端运行旧回归、参数对照及隔离 TCG 测试。Rust 启动验收中旧启动器被拒绝，Linux 也验证了相反顺序。只有原生进程记录、缺失运行记录时保留现场。应用复制到空目录，PATH 只含 QEMU、镜像工具和运行库。Windows 和 Linux 都验证了 GUI 关闭后的存活 | Python、uv、ssh-keygen、Playwright、AT-SPI 等用于驱动测试。未运行真实 Alpine Docker、macOS、VirGL 或无人值守安装。GitHub 托管工作流尚待远端执行 |

两端分别用 3、6、12 和 20 个并发 CLI 客户端读取同一台 TCG 测试机。每组 40 次 PNG 截图与 20 次状态查询均成功。连接队列已满时只在发送协议数据前等待空位，不重放控制命令。Linux 另用 8 个测试线程连续执行 180 轮配置库回归，验证同时创建子进程不会延长文件锁寿命。

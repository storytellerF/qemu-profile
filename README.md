# QEMU Profile

在本机用桌面应用或命令行管理 QEMU 虚拟机。0.2.0 支持 Windows 和 Linux x86_64。CLI 与 Tauri 2 桌面共用 Rust 核心，原生管理通用磁盘虚拟机和已安装的普通 Windows、Ubuntu 工作机。

## 开始使用

核对同名 `.sha256` 后解压便携包。Windows 上打开 `qemu-profile-gui.exe`，或在终端运行 `qemu-profile ui`。示例假设程序目录已加入 PATH。使用当前目录时，PowerShell 加 `.\` 前缀，Linux 加 `./` 前缀。源码构建见[开发指南](DEVELOPMENT.md)。

普通工作机内置验收和通用磁盘管理可脱离源码、插件和 `runtime/scripts` 运行。宿主无需安装 Python、uv、Bash、MSYS2、Node.js、Rust 或 Go，也不会调用宿主 PowerShell 脚本。完整包保留兼容目录，单独复制可执行文件时，使用 `ui` 需将两个程序放在一起。

- Windows 桌面需要 WebView2，Linux 桌面需要 WebKitGTK 4.1。使用命令行时无需图形依赖。
- Windows 上使用中文等非 ASCII 路径时，请选用支持 UTF-8 参数的 QEMU 和 qemu-img。部分构建按系统代码页读取参数，超出字符集的文件名会变成问号。CI 仅对临时测试副本启用 UTF-8，产品不会修改系统设置或外部程序。
- 启动虚拟机需要可执行的 `qemu-system-x86_64` 与 `qemu-img`。原生磁盘模式要求 QEMU 支持本地 Unix 套接字和 PNG 截图。先运行 `qemu-profile doctor` 查看本机环境。后端列表代表编译选项，实际可用性还取决于宿主虚拟化设置。
- 内置验收读取原 SSH 私钥和实例目录中的 `known_hosts`。`whpx-reset` 使用已准备的配方缓存，可用 `QEMU_PROFILE_WHPX_RUNTIME` 指向含 `runtime.json` 的目录。原生启动不会下载、构建或安装运行资源。
- 自动安装、续装、macOS、VirGL、自定义工作机和 Alpine 启停需要兼容目录及 Python 3.10+。建议用 Python 3.12 独立环境执行 `python -m pip install -r runtime/scripts/requirements-guests.txt`，设置 `QEMU_PROFILE_PYTHON`。Alpine 还需要 Bash、gvproxy 和其他[后端依赖](runtime/README.md#前提条件)。Windows 可设置 `QEMU_BASH_BINARY` 指向 Git Bash。
- 镜像、固件、密钥、QEMU 及平台运行库由使用者准备。安装时可能需要下载或构建配套运行时。开发指南列出验证方式和平台限制。

## 创建或接入虚拟机

**导入配置** 可选择工作机 JSON 或 Alpine 的 `.profile`。导入会解析相对于源文件的路径，保存独立配置副本，保留原文件和磁盘。导入不会执行脚本。工作机的自定义参数、验收程序和镜像在启动时可访问宿主资源，请先审查完整配置。JSON 扩展字段会保留，兼容启动器会拒绝不支持的字段。

**新建虚拟机** 按工作虚拟机和容器后端展示预设。先填写配置，再检查、保存，安装和启动需要单独确认。高级选项可以切换到 JSON 模式编辑。Alpine 使用键值表，编辑器内所有值均为字符串。

| 预设 | 输入与限制 |
| --- | --- |
| Ubuntu Server | 支持 cloud-init 的 amd64 云镜像、校验值和 SSH 密钥对 |
| Windows | 兼容 BIOS 的英文 x64 ISO、映像版本、校验值和 SSH 密钥对 |
| Ubuntu Desktop · VirGL | Windows WHPX 和配套桌面运行要求文件 |
| macOS · KVM / Reims | 分别面向 Linux 或 Windows，需自行配置固件、引导和 bootstrap |
| Alpine Docker | 独立的 Docker 与 Testcontainers 后端，沿用旧版全局运行锁 |
| QEMU · QCOW2 / RAW | 只读引用已有底盘，在独立 qcow2 增量盘记录修改。可挂载 ISO，也可以创建空白磁盘 |

原生磁盘模式显式默认为 TCG。使用已有底盘时，容量继承自原盘，需保持原盘路径与内容稳定。选择空白盘时，固件启动后可能显示无可启动设备。只读预览不能代替系统安装需要的键鼠。工作机预设默认不带 Appium，可在 JSON 中按[兼容运行时说明](runtime/README.md)添加。仅使用可信来源给出的校验值验证介质，计算本地文件摘要本身不能验证来源。

## 查看与操作

首页支持卡片、列表、搜索和状态筛选。图形客户机卡片可见时约每 8 秒刷新，详情页约每 1.6 秒刷新，可全屏、手动刷新或另存为新 PNG。抓图失败保留最近一帧并显示时间及错误。

- `state` 反映实例生命周期。`booting` 表示等待工作机验收，`ready` 表示本代启动验收通过。`qmpReady` 单独表示管理通道可用性。
- `sshStatus` 和 `serviceStatus` 分别报告服务状态。普通刷新检查 SSH 横幅和本机转发。`health` 对工作机核验 SSH 主机密钥和用户身份，并经 SSH 检查客户机 Appium。未开启本机转发时，两处 Appium 结果可以不同。Docker API 通过 `/_ping` 检查健康状态。
- `occupancy` 显示空闲、租用、专用或未知。占用时仍可观察。归属不明时拒绝修改。

**容器后端** 在首页单独列出所有 Alpine Docker 配置。它们与工作虚拟机共用搜索和状态筛选，同时只能运行一个后端。选择后端可查看和复制本机 Docker API、SSH 地址，查看已关联配置的 Testcontainers 端口池与转发规则。自动发现的后端按默认端口探测，需导入原始 `.profile` 才能确认实际设置。关机或重启后端会中断依赖它的容器和测试。

```sh
qemu-profile preset list
qemu-profile create --preset disk --name demo --image /path/to/base.qcow2 --format qcow2
qemu-profile list --json
qemu-profile start demo
qemu-profile status demo
qemu-profile screenshot demo -o boot.png
qemu-profile stop demo --wait
```

```sh
qemu-profile validate /path/to/guest.json
qemu-profile import /path/to/guest.json
qemu-profile preset show ubuntu --name test-vm
qemu-profile install test-vm --requirements /path/to/requirements.json
```

`preset show` 只打印草稿。填写必需字段并导入后再安装。已有工作机可直接导入原配置并保留安装回执。运行 `qemu-profile --help` 查看所有入口。命令支持名称和稳定 ID，重名时用 ID。`show`、`plan`、日志和截图可能含私有数据，仅在可信环境查看。

```sh
qemu-profile status work --json
qemu-profile show work
qemu-profile edit work /path/to/updated.json --if-revision REVISION --json
qemu-profile plan work --json
qemu-profile start work --json
qemu-profile health work --json
qemu-profile screenshot work -o screen.png --if-launch LAUNCH
qemu-profile restart work --if-launch LAUNCH --json
qemu-profile stop work --wait --if-launch NEW_LAUNCH --json
```

`REVISION`、`LAUNCH` 和 `NEW_LAUNCH` 需替换为当前返回值。`plan` 以全零代次预览参数。编辑要求实例已停止且未被占用。正常关机发送 ACPI 请求，`stop --wait` 和 `restart` 最多等待关机 60 秒，超时保留原实例。确认可以丢弃未保存的数据后，才使用 `stop work --force --if-launch LAUNCH`。旧代次请求不会作用于新启动的实例。

对已确认退出的记录使用 `recover work --if-launch LAUNCH`。无运行代次的遗留状态可执行 `recover work`。归属或任务结果不明时保留现场。更改运行要求、续装和旧任务恢复使用显式 `guest` 入口。原生操作失败会直接报错。详见[迁移清单与恢复说明](docs/migration.md)。

原生命令成功返回 0，操作失败返回 1，参数错误返回 2。使用 `--json` 时控制命令把成功结果写到标准输出，错误对象写到标准错误并包含 `ok`、`code` 和 `error`。`screenshot -o -` 直接输出 PNG。`guest` 与 `mcp` 保持各自协议。查询成功后仍应检查返回的运行、服务和占用状态。

自动化可按 `code` 区分 `launch_changed`、`revision_changed`、`operation_in_progress`、`lease_retained`、`scope_denied`、`port_unavailable` 和 `shutdown_pending`。参数错误使用 `invalid_arguments`，其他操作失败使用 `operation_failed`。遇到代次变化或未完成关机时先重新查询，勿自动强退。

## 克隆

```sh
qemu-profile clone demo independent
qemu-profile clone demo linked --linked
qemu-profile clone /path/to/template new-ubuntu --template
qemu-profile clone /path/to/template new-windows --template --specialize /path/to/adapter.exe
```

通用磁盘要求源实例已停止。默认完整复制会合并底盘内容。`--linked` 复制当前增量，仅共享原底盘，须保持底盘路径和内容稳定。通用盘内的账号、主机名和软件标识由操作者负责重新初始化。

工作机从经审查、清除原身份的只读模板创建。先导入使用新名称、新状态目录、独立端口及匹配 Ed25519 密钥对的目标配置。Ubuntu 内置生成 cloud-init 介质。Windows 须额外指定可信离线适配器。旧 Python 适配器使用 `guest clone`。首次启动通过验收后才写入 `installed.json`。桌面入口位于已停止的通用磁盘详情页，或尚未创建磁盘的工作机目标详情页。

## 迁移与数据位置

| 位置 | 用途 |
| --- | --- |
| `~/.qemu-profile/profiles` | 已保存的私有配置，按状态目录生成稳定 ID |
| `~/.qemu-profile/machines` | 新工作机的默认状态目录 |
| `~/.qemu-profile/disks` | 原生增量盘、日志和启动记录 |
| `~/.qemu-guests/registry` | 既有工作机及兼容启动器的注册表 |
| `~/.qemu-alpine-docker` | Alpine 存储、服务和锁 |

`QEMU_PROFILE_HOME`、`QEMU_GUESTS_REGISTRY_DIR`、`QEMU_ALPINE_BASE_DIR` 分别覆盖上述目录。切换测试库时需同时设置三者。不要将私有目录放进源码树。

旧工作机及默认 Alpine 后端会自动发现。注册表不含完整安装配置，因此首次显示为只读。导入原配置后关联同一个状态目录，原有租约、专用范围、安装回执及启动代次继续生效。自定义 Alpine 后端需导入对应的 `.profile`。避免移动、复用其他实例的状态目录或直接删除锁。出现待恢复时先查阅[恢复指南](runtime/docs/work-guests.md#持锁进程退出后)。早期使用前台监督进程的工作机须用原监督进程完成停机。

已启动的虚拟机可以独立于窗口运行。安装、启动验收和重启尚未结束时请保持调用程序运行。管理应用使用本地 IPC，不开放 Web 管理端口，不提供远程输入或常驻管理服务。

## 只读 MCP

在支持 MCP Apps 的宿主中，将 stdio 命令设为 `qemu-profile`，参数为 `["mcp"]`。需要安装 uv，首次运行会解析固定的 Python 依赖。面板读取本地目录和容器状态，画面工具只对应用开放。自定义 Docker 探测使用 `QEMU_STATUS_PROFILE` 指定 Alpine 配置。MCP 不提供安装、启停或修改配置的工具。

## 来源

兼容层迁自 [storytellerF/me 的 QEMU 实现](https://github.com/storytellerF/me/tree/1be5f131e3df68499f4207e1b51689f10b7278e6/plugins/qemu-guests)。保留运行时脚本、模板、预设、测试、平台补丁及驱动附带的许可证。新项目可以独立构建运行。

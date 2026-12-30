# 开发与验证

## 构建

使用稳定版 Rust 1.96 或以上、Node.js 24 或以上和 npm。Windows 使用 MSVC C++ 构建工具和 WebView2。Linux 需要 WebKitGTK 4.1、GTK 3、图标和系统托盘开发包，Ubuntu 依赖安装命令见 [CI](.github/workflows/check.yml)。构建旧 MCP 面板时才需要在 `runtime/ui` 另行安装依赖。

```sh
npm ci
cargo build --locked -p qemu-profile
npm run desktop
```

开发时 Vite 只监听回环地址，需从 Tauri 使用应用。CLI 的默认 Cargo 工作区不依赖前端。打包脚本需要 Python 3.10+ 和 Git。发布构建前，在当前终端为 Rust 的诊断信息设置路径映射。否则可执行文件可能包含编译者的主目录，打包脚本会拒绝这些文件。

Windows PowerShell 可同时覆盖两种路径分隔符。

```powershell
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$HOME=/build" + [char]31 + "--remap-path-prefix=$($HOME.Replace('\','/'))=/build"
```

Linux 只需映射一种路径。

```sh
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/build"
```

在相同终端中从仓库根目录构建发行包。

```sh
cargo build --release --locked -p qemu-profile
npm run bundle
python scripts/package.py
```

`artifacts/` 下生成便携 ZIP 和摘要，或通过 `--output` 指定独立目录。脚本比对 CLI、前端、npm 锁文件和 Tauri 的版本，只收录两个 release 程序、文档和限定目录中受 Git 跟踪的运行时文件。它拒绝镜像、私钥及实例状态文件，替换同版本同平台的本地生成包，不发布到网络。Linux 解压时请保留执行权限。

## 持续集成与发布

[构建工作流](.github/workflows/build.yml) 在推送到 `main` 或向 `main` 提交 PR 时运行测试。[发布工作流](.github/workflows/release.yml)在发布 GitHub Release 时独立运行。两个入口共用 [Check](.github/workflows/check.yml)。Windows 和 Linux 各生成一个 Actions 产物，包含便携 ZIP 和对应的 `.sha256` 文件。Go 代理在 Linux 上运行 `go test -race ./...`。

仅主分支推送保存 Actions 缓存，PR 只读恢复。PR 可恢复同平台、同工具链的主分支缓存。桌面和运行时前端按各自的 npm 锁文件缓存，pip、uv、Go 和 Playwright 也分别使用对应的依赖文件或测试脚本生成缓存键。

发布前更新项目版本并在目标提交上创建标签。正式版或预发布版发布后，工作流构建该标签。发布构建只读恢复依赖缓存，不重复运行测试。打包校验成功后，上传任务下载本次运行的产物，核对两个 ZIP 的校验值，再把这四个文件附到触发构建的 Release。重跑时跳过内容相同的附件，保留已有的同名文件。仅推送标签或保存草稿不会上传附件。

[Dependabot](.github/dependabot.yml) 每周按 GitHub Actions、Cargo、npm、pip、Go 模块和 Docker 分组检查版本更新。两个 npm 目录共用一组。启用安全更新后，各生态的安全修复单独成组。若更新 `runtime/ui` 后生成的面板有变化，运行 `npm ci --prefix runtime/ui` 和 `npm run build --prefix runtime/ui`，将更新的 `runtime/templates/status-panel.html` 一并提交。

## 结构与兼容性

- `crates/core` 负责配置读写、目录合并、状态与生命周期。以状态目录的规范路径计算兼容 ID，保存时使用目录锁、实例锁和同目录原子替换。编辑要求修订值一致且实例已停止。仅目录发现不产生控制权限。
- `lifecycle` 是操作入口。`plan`、`hardware` 管理受控 QEMU 参数，`native` 管理通用盘，`work` 管理普通工作机。`platform` 分离 Win32 与 Linux 的进程、路径和监听器实现。`endpoint` 和 `qmp` 在实际控制连接上检查对端。`machine`、`lease`、`registry` 和 `recovery` 处理代次、锁、专用范围和故障证据。详见[迁移清单](docs/migration.md)。
- `installation` 校验旧安装及初始化约束，`storage` 和 `clone` 只在磁盘关闭后检查、创建或复制镜像。通用盘首次核验后保留 `disk-identity.json`，绑定文件身份、容量和底盘指纹。原生通用克隆生成单独的 `mac_address`。旧工作机继续使用原有磁盘层和回执。
- `services` 通过 russh 和 HTTP/1.1 探测服务。普通状态不执行远端脚本。内置启动验收在客户机执行原生初始化检查。SSH 只读取对应实例的主机密钥记录，使用已配置、可非交互读取的私钥。遇到不支持的凭据或主机密钥策略应恢复受支持的配置，禁止禁用主机验证。
- `crates/cli` 和 `apps/desktop` 共用核心。桌面命令把文件与进程工作交给阻塞线程池。`apps/web/src/host.ts` 管理生命周期、命令和画面状态。配置保存在用户私有目录，前端不直接执行命令。
- `runtime` 保留自动安装、特殊运行时、Alpine 编排、Appium 部署、Testcontainers、Docker 代理及 MCP Apps。兼容目录默认与可执行文件同级，开发构建也可从 target 目录定位。使用 `QEMU_PROFILE_RUNTIME` 覆盖。只有显式兼容入口才调用脚本。旧接口细节见[运行时开发说明](runtime/DEVELOPMENT.md)。

### 模板适配器

`clone TEMPLATE TARGET --template` 使用只读 `base.qcow2` 和同目录 `template.json`。模板目录名沿用原来的 32 位小写十六进制 ID。目标配置、账号、安装回执和磁盘容量必须匹配且端口互不冲突。Ubuntu 自动生成 CIDATA。Windows 必须由操作者提供 `--specialize`，不从模板自动查找程序。

适配器接收三个参数，依次为系统名、暂存增量盘绝对路径、`instance.json` 绝对路径。工作目录为暂存实例。请求包含 `instance-id`、`local-hostname` 和 `user`，后者携带用户名与 SSH 公钥。适配器只操作新增量盘和暂存资源，须在一小时内以 0 退出，并在标准输出写入不超过 4096 字节的唯一 JSON 对象 `{"version":1,"os":"windows","instance-id":"与请求一致的值"}`。Windows 要求原生 EXE。适配器应避免记录凭据。原 Python 协议可通过 `guest clone` 使用。

## 验证

```sh
npm test
npm run build
cargo fmt --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
npm ci --prefix runtime/ui
npm run build --prefix runtime/ui
npm test --prefix runtime/ui
```

Linux 和 Windows 使用 QEMU、qemu-img、Python 和 uv 执行隔离验收。`ssh-keygen` 只供测试驱动生成临时密钥。`native.py` 校验 ZIP 摘要及内容，再将程序复制到没有脚本的目录，使用只含 QEMU、镜像工具和必要库的 PATH。测试进程使用临时配置库、注册表、Alpine 根、磁盘与动态端口。`--shutdown-timeout` 额外等待约一分钟，验证无 ACPI 响应时重启不会强退。传入目录时该目录应只有一份 ZIP，也可直接传入文件名。

```sh
cargo test --locked --test catalog -- --ignored
python tests/native.py --archive artifacts --shutdown-timeout
uv run --script tests/compatibility.py --bin target/release
uv run --script tests/desktop.py --bin target/release --standalone --output artifacts/screens
```

跨平台执行已编译的 `catalog` 测试时，可用 `QEMU_PROFILE_TEST_BINARY` 指向目标机解压后的 CLI 绝对路径。此变量仅由测试程序读取。

`compatibility.py` 将旧 Python 启动计划作为对照，并测试新旧运行记录交接和 MCP。Windows 桌面测试需要交互式会话和 WebView2，调试端口只用于测试窗口，用户数据目录独立。Linux 桌面测试需要 AT-SPI、Xvfb、Openbox、python3-xlib、Pillow 及系统 Python 绑定。在独立测试显示中运行，完整依赖见 Check 工作流。

```sh
dbus-run-session -- xvfb-run -a -s "-screen 0 1400x1000x24" sh -c '
  openbox >/dev/null 2>&1 &
  /usr/bin/python3 tests/linux_desktop.py --archive artifacts --output artifacts/screens
'
```

TCG 合成工作机使用测试可执行文件模拟验收，仅用于验证生命周期事务。要测试完整客户机，另行提供可信的全新 Ubuntu amd64 cloud-init QCOW2 镜像和发布方摘要。镜像须独立、虚拟容量不超过 8 GiB。下列测试只使用副本和新密钥，默认 TCG，Windows 可追加 `--whpx-runtime` 和已准备的运行时目录。

```sh
python tests/ubuntu.py --archive artifacts --image /path/to/cloud.qcow2 --sha256 TRUSTED_SHA256
```

Windows 真实系统验证另需经过审查的只读模板和对应的离线适配器。使用一次性身份和独立端口，确认客户机内核验、认证 SSH、Appium、截图、ACPI 重启、过期代次拒绝和正常关机。不要将模板、专用适配器、私有配置或测试凭据提交到仓库。

普通 Windows 会话中，管理进程会检查 Job Object 的关闭策略。若外层作业关闭会杀死 VM 且不允许脱离，默认拒绝启动。仅在负责回收所有临时 VM 的测试作业中可显式设置 `QEMU_PROFILE_JOB_LIFETIME=inherit`。CLI 和 GUI 退出不会主动关闭已启动的 VM，测试作业本身结束仍可能终止它们。

兼容层测试从 `runtime` 目录运行。依赖、离线和实际进程检查见 [CI](.github/workflows/check.yml)。Windows 中把 `BASH_TEST_BINARY` 和 `QEMU_BASH_BINARY` 指向 Git Bash，将其 `usr/bin` 追加到本次测试的 PATH。工作机镜像、安装、热重启、GPU 和 Docker 端到端验收需要另外准备隔离资源，参阅[平台验证记录](runtime/DEVELOPMENT.md)。

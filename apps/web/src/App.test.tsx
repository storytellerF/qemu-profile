// @vitest-environment jsdom
import { beforeEach, afterEach, vi, it, expect } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { App } from "./App";
import { Library } from "./host";
import type { Api, Machine, Config } from "./api";

beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
});
afterEach(cleanup);

it("imports through the form, previews the preserved extensions and saves only on confirmation", async () => {
  const doc: Config = {
    engine: "work",
    data: { os: "ubuntu", name: "work", cpus: 2, extra: "kept" },
    revision: null,
  };
  const vm = {
    name: "work",
    id: "abc",
    managed: true,
    engine: "work",
    os: "ubuntu",
    state: "stopped",
    warnings: [],
    memory: 1024,
    cpus: 2,
  } as unknown as Machine;
  const save = vi.fn(async () => "abc");
  const execute = vi.fn();
  const api = {
    environment: async () => [null, []],
    report: async () => ({
      machines: save.mock.calls.length ? [vm] : [],
      warnings: [],
    }),
    pick: async () => "work.json",
    importFile: async () => doc,
    preview: async () => vm,
    save,
    execute,
  } as unknown as Api;
  const host = new Library(api);
  const user = userEvent.setup();
  render(<App host={host} />);
  await screen.findByText("创建第一台虚拟机");
  await user.click(screen.getAllByRole("button", { name: "导入配置" })[0]);
  await user.click(await screen.findByText("编辑 JSON"));
  const text = screen.getByRole("textbox", {
    name: "原始 JSON",
  }) as HTMLTextAreaElement;
  expect(JSON.parse(text.value)).toEqual(doc.data);
  await user.click(screen.getByText("检查配置"));
  await screen.findByText("确认配置");
  expect(save).not.toHaveBeenCalled();
  await user.click(screen.getByText("保存配置"));
  await screen.findByRole("heading", { name: "work" });
  expect(save).toHaveBeenCalledExactlyOnceWith(doc, null);
  expect(execute).not.toHaveBeenCalled();
  host.close();
});

const backend: Machine = {
  id: "container-vm",
  name: "build-runner",
  engine: "alpine",
  os: "alpine",
  cpus: 2,
  memory: 4096,
  state: "running",
  graphical: false,
  managed: true,
  diskPresent: true,
  screenAvailable: false,
  sshPort: 2234,
  servicePort: 2391,
  qmpPort: null,
  sshReady: false,
  serviceReady: true,
  diskSize: "20G",
  pid: 42,
  busy: false,
  dedicated: false,
  accelerator: "tcg",
  launch: "launch",
  revision: "rev",
  warnings: [],
  alpineNetwork: {
    testcontainersStart: 32000,
    testcontainersEnd: 32127,
    forwards: [[8181, 80]],
  },
};

function display(machines: Machine[]) {
  const api = {
    environment: async () => [null, []],
    report: async () => ({ machines, warnings: [] }),
    screen: vi.fn(),
    health: vi.fn(),
    execute: vi.fn(),
    copyAddress: vi.fn().mockResolvedValue(undefined),
  };
  const host = new Library(api as unknown as Api);
  render(<App host={host} />);
  return { user: userEvent.setup(), host, api };
}

it("groups by engine in both layouts and filters both sections together", async () => {
  const guest: Machine = {
    ...backend,
    name: "alpine-docker",
    id: "guest",
    state: "stopped",
    os: "ubuntu",
    engine: "work",
    alpineNetwork: undefined,
  };
  const { user } = display([guest, backend]);
  const group = () => screen.getByRole("region", { name: "容器后端" });
  await screen.findByText("build-runner");
  expect(within(group()).getByText("build-runner")).toBeTruthy();
  expect(
    within(screen.getByRole("region", { name: "工作虚拟机" })).getByText(
      "alpine-docker",
    ),
  ).toBeTruthy();
  await user.click(screen.getByTitle("列表视图"));
  expect(within(group()).getByText("127.0.0.1:2391")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: /已停止/ }));
  expect(screen.queryByRole("region", { name: "容器后端" })).toBeNull();
  await user.click(screen.getByRole("button", { name: /全部/ }));
  await user.type(screen.getByRole("searchbox"), "Testcontainers");
  expect(screen.queryByRole("region", { name: "工作虚拟机" })).toBeNull();
  expect(within(group()).getAllByRole("article")).toHaveLength(1);
});

it("shows Docker and SSH separately, copies configured addresses and warns before shutdown", async () => {
  const { user, api } = display([backend]);
  await user.click(await screen.findByRole("button", { name: "管理后端" }));
  expect(screen.queryByText("虚拟机画面")).toBeNull();
  expect(screen.getByText("端口可连接")).toBeTruthy();
  expect(screen.getByText("未响应")).toBeTruthy();
  expect(screen.getByText("32000 – 32127")).toBeTruthy();
  expect(screen.getByTitle("本机 8181 → 客户机 80")).toBeTruthy();
  await user.click(screen.getByTitle("复制 Docker API 地址"));
  await user.click(screen.getByTitle("复制 SSH 地址"));
  expect(api.copyAddress.mock.calls).toEqual([
    ["tcp://127.0.0.1:2391"],
    ["127.0.0.1:2234"],
  ]);
  expect(api.screen).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "关机" }));
  expect(screen.getByText(/中断该后端上的容器/)).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "取消" }));
  expect(api.execute).not.toHaveBeenCalled();
});

it("distinguishes Docker protocol failure from an SSH banner", async () => {
  const { user } = display([
    { ...backend, serviceStatus: "unhealthy", sshStatus: "protocol" },
  ]);
  await user.click(await screen.findByRole("button", { name: "管理后端" }));
  expect(screen.getByText("异常")).toBeTruthy();
  expect(screen.getByText("已收到协议横幅")).toBeTruthy();
  expect(screen.getByText(/\/_ping/)).toBeTruthy();
});

it("keeps discovered backends read-only and respects their exclusive runtime even when filtered out", async () => {
  const readonly = { ...backend, managed: false, alpineNetwork: undefined };
  const standby = {
    ...backend,
    name: "standby",
    id: "standby",
    state: "stopped" as const,
  };
  const { user, api } = display([readonly, standby]);
  await user.click(await screen.findByRole("button", { name: "查看后端" }));
  expect(screen.getByText("关联已有配置")).toBeTruthy();
  expect(screen.getByText("默认端口")).toBeTruthy();
  expect(screen.queryByText("Testcontainers 端口池")).toBeNull();
  expect(screen.queryByRole("button", { name: "关机" })).toBeNull();
  await user.click(screen.getByRole("button", { name: "返回虚拟机" }));
  await user.type(screen.getByRole("searchbox"), "standby");
  expect(screen.getByText("build-runner 占用中")).toBeTruthy();
  expect(
    screen.getByRole("button", { name: "启动" }).hasAttribute("disabled"),
  ).toBe(true);
  await user.click(screen.getByRole("button", { name: "管理后端" }));
  expect(
    screen.getByRole("button", { name: "启动" }).hasAttribute("disabled"),
  ).toBe(true);
  expect(api.execute).not.toHaveBeenCalled();
});

const nativeGuest: Machine = {
  ...backend,
  id: "work",
  name: "sample",
  engine: "work",
  os: "windows",
  nativeLifecycle: true,
  state: "ready",
  sshStatus: "protocol",
  serviceStatus: "unhealthy",
  qmpReady: true,
  occupancy: "idle",
  alpineNetwork: undefined,
};

it("keeps service failures separate from VM and lease state", async () => {
  const { user, api, host } = display([
    { ...nativeGuest, busy: true, occupancy: "leased" },
  ]);
  await user.click(await screen.findByRole("button", { name: "查看 sample" }));
  expect(screen.getByText("使用中")).toBeTruthy();
  expect(screen.getByText(/已收到协议横幅/)).toBeTruthy();
  expect(screen.getByText(/· 异常/)).toBeTruthy();
  for (const name of ["关机", "强制退出", "重启", "核验服务"]) {
    expect(screen.getByRole("button", { name }).hasAttribute("disabled")).toBe(
      true,
    );
  }
  expect(api.execute).not.toHaveBeenCalled();
  host.close();
});

it("requires confirmation with the selected generation for native force quit", async () => {
  const { user, api, host } = display([nativeGuest]);
  await user.click(await screen.findByRole("button", { name: "查看 sample" }));
  await user.click(screen.getByRole("button", { name: "强制退出" }));
  expect(screen.getByText(/未保存的更改可能丢失/)).toBeTruthy();
  expect(api.execute).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "确认强制退出" }));
  expect(api.execute).toHaveBeenCalledExactlyOnceWith(
    nativeGuest,
    "quit",
    null,
  );
  host.close();
});

it("offers recovery for a retained lease without enabling shutdown", async () => {
  const vm = { ...nativeGuest, testOwner: "owner-exited", busy: true };
  const { user, api, host } = display([vm]);
  await user.click(await screen.findByRole("button", { name: "查看 sample" }));
  expect(
    screen.getByRole("button", { name: "关机" }).hasAttribute("disabled"),
  ).toBe(true);
  await user.click(screen.getByRole("button", { name: "恢复" }));
  await user.click(screen.getByRole("button", { name: "确认恢复" }));
  expect(api.execute).toHaveBeenCalledExactlyOnceWith(vm, "recover", null);
  host.close();
});

it("keeps a timestamped guest health result separate from the local Appium port", async () => {
  const { user, api, host } = display([nativeGuest]);
  api.health.mockResolvedValue({
    ...nativeGuest,
    sshStatus: "ready",
    serviceStatus: "ready",
  });
  await user.click(await screen.findByRole("button", { name: "查看 sample" }));
  await user.click(screen.getByRole("button", { name: "核验服务" }));
  const dialog = await screen.findByRole("dialog");
  await user.click(within(dialog).getByTitle("关闭"));
  expect(screen.getByText("Appium · 健康")).toBeTruthy();
  expect(screen.getByText(/· 异常/)).toBeTruthy();
  api.health.mockResolvedValue({
    ...nativeGuest,
    launch: "later",
    sshStatus: "ready",
  });
  await user.click(screen.getByRole("button", { name: "核验服务" }));
  await screen.findByText(/实例已变化/);
  expect(screen.queryByText("SSH 身份已确认")).toBeNull();
  host.close();
});

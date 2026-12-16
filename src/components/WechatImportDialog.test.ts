/**
 * WechatImportDialog 组件测试
 *
 * 测试目标:
 * - 可见性:visible=false 不渲染,visible=true 渲染并自动触发环境检测
 * - 检测展示:数据目录/账号/版本/策略;未找到时展示引导;≥4.1.13 时禁用扫描
 * - 扫描:成功填充链接列表并默认全选;结构化错误按 kind 映射指引文案
 * - 转换:未选目录/无勾选时禁用;run 调用参数正确;进度事件驱动计数与状态;
 *   结束后展示汇总并可打开输出目录
 * - 勾选:全选/全不选
 *
 * 约定对齐 ExportMenu.test.ts:i18n mock 返回扁平 map;Tauri API 用 vi.mock 替身。
 */

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { render, cleanup, fireEvent } from "@testing-library/svelte";

// ---- Tauri invoke 事件与 listen 替身 ----
type ProgressHandler = (event: { payload: unknown }) => void;
const invokeMock = vi.fn();
let progressHandler: ProgressHandler | null = null;
const unlistenMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (_event: string, handler: ProgressHandler) => {
    progressHandler = handler;
    return unlistenMock;
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(async () => "/tmp/chosen-out"),
}));

vi.mock("@tauri-apps/plugin-opener", () => ({
  openPath: vi.fn(async () => undefined),
}));

vi.mock("../i18n/locale.svelte.ts", () => {
  const map: Record<string, string> = {
    "wechatImport.title": "从微信导入链接",
    "wechatImport.close": "关闭",
    "wechatImport.checkDetecting": "正在检测微信环境…",
    "wechatImport.checkRetry": "重新检测",
    "wechatImport.notFound": "未找到微信数据目录",
    "wechatImport.notFoundHint": "提示：未找到",
    "wechatImport.dataDir": "数据目录",
    "wechatImport.account": "账号",
    "wechatImport.messageDbs": "消息库 {count} 个",
    "wechatImport.version": "版本",
    "wechatImport.versionUnknown": "未知",
    "wechatImport.wechatRunning": "微信运行中（pid {pid}）",
    "wechatImport.wechatNotRunning": "微信未运行",
    "wechatImport.strategyMemoryLiteral": "密钥策略：内存扫描",
    "wechatImport.strategyUnsupported": "密钥策略：暂不支持",
    "wechatImport.unsupportedHint": "检测到微信 {version}：暂不支持",
    "wechatImport.keyCached": "密钥已缓存",
    "wechatImport.scanButton": "扫描链接",
    "wechatImport.scanning": "正在提取密钥并扫描链接…",
    "wechatImport.scanFailed": "扫描失败",
    "wechatImport.errNoPermission": "无权读取微信进程内存",
    "wechatImport.errVersionNotSupported": "微信 {version} 暂不支持",
    "wechatImport.errKeyNotFound": "未找到密钥",
    "wechatImport.errDataDirNotFound": "未找到微信数据目录，请先登录",
    "wechatImport.errWechatNotRunning": "微信未运行，请启动",
    "wechatImport.errDb": "消息库读取失败：{message}",
    "wechatImport.linksFound": "找到 {count} 个链接",
    "wechatImport.linksEmpty": "没有找到链接",
    "wechatImport.selectAll": "全选",
    "wechatImport.selectNone": "全不选",
    "wechatImport.outDir": "输出目录",
    "wechatImport.chooseOutDir": "选择目录",
    "wechatImport.skipExisting": "跳过已存在的文件",
    "wechatImport.runButton": "开始转换",
    "wechatImport.running": "正在转换…",
    "wechatImport.cancel": "取消",
    "wechatImport.cancelled": "已取消",
    "wechatImport.progress": "{done}/{total}",
    "wechatImport.statusOk": "成功",
    "wechatImport.statusFailed": "失败",
    "wechatImport.statusSkipped": "跳过",
    "wechatImport.statusFetching": "抓取中",
    "wechatImport.done": "转换完成：成功 {ok} · 失败 {failed} · 跳过 {skipped}",
    "wechatImport.openOutDir": "打开输出目录",
    "wechatImport.rescan": "重新扫描",
  };
  return {
    t: (key: string, params?: Record<string, string | number>) => {
      let s = map[key] ?? key;
      if (params) {
        for (const [k, v] of Object.entries(params)) s = s.split(`{${k}}`).join(String(v));
      }
      return s;
    },
    locale: { value: "zh-CN" },
    setLocale: vi.fn(),
    persistLocale: vi.fn(),
    detectLocale: vi.fn(() => "zh-CN"),
  };
});

import WechatImportDialog from "./WechatImportDialog.svelte";
import { openPath } from "@tauri-apps/plugin-opener";

const foundCheck = {
  found: true,
  dataDir: "/home/u/Documents/xwechat_files",
  wxid: "wxid_abc",
  dbCount: 2,
  wechatPid: 4321,
  exePath: "/opt/wechat/wechat",
  version: "4.1.12",
  versionSource: "process-elf",
  strategy: "memory-literal",
  keyCached: false,
};

const twoLinks = [
  { url: "https://a.example/x", title: "文章A", desc: "", createTime: 1700000000 },
  { url: "https://b.example/y", title: "文章B", desc: "", createTime: 1700000500 },
];

function lastInvoke(name: string): Record<string, unknown> | undefined {
  const calls = invokeMock.mock.calls.filter((c) => c[0] === name);
  return calls.at(-1)?.[1] as Record<string, unknown> | undefined;
}

beforeEach(() => {
  localStorage.clear();
  invokeMock.mockReset();
  unlistenMock.mockClear();
  progressHandler = null;
});

afterEach(() => {
  cleanup();
});

describe("WechatImportDialog", () => {
  it("visible=false 时不渲染", () => {
    render(WechatImportDialog, { props: { visible: false } });
    expect(document.getElementById("wechat-import-dialog")).toBeNull();
  });

  it("打开后自动检测并展示环境信息", async () => {
    invokeMock.mockResolvedValue(foundCheck);
    render(WechatImportDialog, { props: { visible: true } });
    expect(invokeMock).toHaveBeenCalledWith("wechat_import_check");
    const dialog = document.getElementById("wechat-import-dialog")!;
    await vi.waitFor(() => expect(dialog.textContent).toContain("wxid_abc"));
    expect(dialog.textContent).toContain("4.1.12");
    expect(dialog.textContent).toContain("密钥策略：内存扫描");
  });

  it("检测不到数据目录时展示引导文案", async () => {
    invokeMock.mockResolvedValue({ ...foundCheck, found: false, dataDir: null, wxid: null, dbCount: 0 });
    render(WechatImportDialog, { props: { visible: true } });
    const dialog = document.getElementById("wechat-import-dialog")!;
    await vi.waitFor(() => expect(dialog.textContent).toContain("未找到微信数据目录"));
    // 扫描按钮禁用
    const scan = dialog.querySelector<HTMLButtonElement>(".wechat-scan")!;
    expect(scan.disabled).toBe(true);
  });

  it("检测返回 null 时只检测一次并展示未找到引导（避免 effect 无限重试）", async () => {
    invokeMock.mockResolvedValue(null);
    render(WechatImportDialog, { props: { visible: true } });
    const dialog = document.getElementById("wechat-import-dialog")!;
    await vi.waitFor(() => expect(dialog.textContent).toContain("未找到微信数据目录"));
    const checkCalls = () =>
      invokeMock.mock.calls.filter(([cmd]) => cmd === "wechat_import_check").length;
    expect(checkCalls()).toBe(1);
    await new Promise((r) => setTimeout(r, 30));
    expect(checkCalls()).toBe(1);
  }, 3000);

  it("检测到新版微信（unsupported）时展示版本提示并禁用扫描", async () => {
    invokeMock.mockResolvedValue({
      ...foundCheck,
      version: "4.1.13",
      strategy: "unsupported",
    });
    render(WechatImportDialog, { props: { visible: true } });
    const dialog = document.getElementById("wechat-import-dialog")!;
    await vi.waitFor(() => expect(dialog.textContent).toContain("检测到微信 4.1.13：暂不支持"));
    const scan = dialog.querySelector<HTMLButtonElement>(".wechat-scan")!;
    expect(scan.disabled).toBe(true);
  });

  it("扫描成功：填充链接列表并默认全选", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "wechat_import_check") return foundCheck;
      if (cmd === "wechat_import_scan_links") return { links: twoLinks, wxid: "wxid_abc", dataDir: "/d", version: "4.1.12" };
      return null;
    });
    render(WechatImportDialog, { props: { visible: true } });
    const scanBtn = await vi.waitFor(
      () => {
        const el = document.querySelector<HTMLButtonElement>(".wechat-scan")!;
        expect(el.disabled).toBe(false);
        return el;
      }
    );
    await fireEvent.click(scanBtn);
    const dialog = document.getElementById("wechat-import-dialog")!;
    await vi.waitFor(() => expect(dialog.textContent).toContain("找到 2 个链接"));
    const checkboxes = dialog.querySelectorAll<HTMLInputElement>(".wechat-link-check");
    expect(checkboxes.length).toBe(2);
    expect(checkboxes[0]!.checked).toBe(true);
    expect(checkboxes[1]!.checked).toBe(true);
  });

  it("扫描失败：NoPermission 错误映射为 ptrace 指引文案", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "wechat_import_check") return foundCheck;
      if (cmd === "wechat_import_scan_links")
        throw { kind: "NoPermission", message: "denied" };
      return null;
    });
    render(WechatImportDialog, { props: { visible: true } });
    const scanBtn = await vi.waitFor(() => {
      const el = document.querySelector<HTMLButtonElement>(".wechat-scan")!;
      expect(el.disabled).toBe(false);
      return el;
    });
    await fireEvent.click(scanBtn);
    const dialog = document.getElementById("wechat-import-dialog")!;
    await vi.waitFor(() => expect(dialog.textContent).toContain("无权读取微信进程内存"));
  });

  it("全选/全不选切换勾选状态", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "wechat_import_check") return foundCheck;
      if (cmd === "wechat_import_scan_links") return { links: twoLinks, wxid: "w", dataDir: "/d", version: null };
      return null;
    });
    render(WechatImportDialog, { props: { visible: true } });
    const scanBtn = await vi.waitFor(() => {
      const el = document.querySelector<HTMLButtonElement>(".wechat-scan")!;
      expect(el.disabled).toBe(false);
      return el;
    });
    await fireEvent.click(scanBtn);
    await vi.waitFor(() => {
      expect(document.querySelectorAll(".wechat-link-check").length).toBe(2);
    });
    const dialog = document.getElementById("wechat-import-dialog")!;
    await fireEvent.click(dialog.querySelector<HTMLElement>(".wechat-selnone")!);
    await vi.waitFor(() => {
      const boxes = dialog.querySelectorAll<HTMLInputElement>(".wechat-link-check");
      expect(boxes[0]!.checked).toBe(false);
    });
    await fireEvent.click(dialog.querySelector<HTMLElement>(".wechat-selall")!);
    await vi.waitFor(() => {
      const boxes = dialog.querySelectorAll<HTMLInputElement>(".wechat-link-check");
      expect(boxes[1]!.checked).toBe(true);
    });
  });

  it("未选输出目录时转换按钮禁用；选目录后按勾选与选项发起 run 并消费进度事件", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "wechat_import_check") return foundCheck;
      if (cmd === "wechat_import_scan_links") return { links: twoLinks, wxid: "w", dataDir: "/d", version: null };
      if (cmd === "wechat_import_run")
        return { ok: 1, failed: 1, skipped: 0, cancelled: false, outDir: "/tmp/chosen-out" };
      return null;
    });
    render(WechatImportDialog, { props: { visible: true } });
    const scanBtn = await vi.waitFor(() => {
      const el = document.querySelector<HTMLButtonElement>(".wechat-scan")!;
      expect(el.disabled).toBe(false);
      return el;
    });
    await fireEvent.click(scanBtn);
    await vi.waitFor(() => expect(document.querySelectorAll(".wechat-link-check").length).toBe(2));

    const runBtn = document.querySelector<HTMLButtonElement>(".wechat-run")!;
    expect(runBtn.disabled).toBe(true);

    await fireEvent.click(document.querySelector<HTMLButtonElement>(".wechat-pick")!);
    await vi.waitFor(() => expect(runBtn.disabled).toBe(false));
    // 选目录已持久化
    expect(JSON.parse(localStorage.getItem("glim-reader-wechat-outdir")!)).toBe("/tmp/chosen-out");

    // 取消勾选第二项 → 只转换第一项
    const boxes = document.querySelectorAll<HTMLInputElement>(".wechat-link-check");
    await fireEvent.click(boxes[1]!);
    await fireEvent.click(runBtn);

    await vi.waitFor(() => {
      expect(lastInvoke("wechat_import_run")).toBeTruthy();
    });
    const runArgs = lastInvoke("wechat_import_run")!;
    expect(runArgs.options).toMatchObject({
      outDir: "/tmp/chosen-out",
      skipExisting: false,
      links: [{ url: "https://a.example/x" }],
    });

    // 模拟后端进度事件
    progressHandler?.({
      payload: {
        done: 1, total: 1, url: "https://a.example/x", title: "文章A",
        status: "ok", file: "/tmp/chosen-out/文章A.md", error: null,
      },
    });
    const dialog = document.getElementById("wechat-import-dialog")!;
    await vi.waitFor(() => {
      expect(dialog.textContent).toContain("转换完成：成功 1 · 失败 1 · 跳过 0");
    });
    // 汇总出现后可打开输出目录
    await fireEvent.click(dialog.querySelector<HTMLButtonElement>(".wechat-open-dir")!);
    await vi.waitFor(() => expect(openPath).toHaveBeenCalledWith("/tmp/chosen-out"));
    // run 结束后进度订阅解除
    expect(unlistenMock).toHaveBeenCalled();
  });

  it("skipExisting 勾选进入 run 参数", async () => {
    localStorage.setItem("glim-reader-wechat-outdir", JSON.stringify("/persisted-dir"));
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "wechat_import_check") return foundCheck;
      if (cmd === "wechat_import_scan_links") return { links: twoLinks, wxid: "w", dataDir: "/d", version: null };
      if (cmd === "wechat_import_run") return { ok: 2, failed: 0, skipped: 0, cancelled: false, outDir: "/persisted-dir" };
      return null;
    });
    render(WechatImportDialog, { props: { visible: true } });
    const scanBtn = await vi.waitFor(() => {
      const el = document.querySelector<HTMLButtonElement>(".wechat-scan")!;
      expect(el.disabled).toBe(false);
      return el;
    });
    await fireEvent.click(scanBtn);
    await vi.waitFor(() => expect(document.querySelectorAll(".wechat-link-check").length).toBe(2));
    // 输出目录从 localStorage 恢复 → run 可用
    const runBtn = await vi.waitFor(() => {
      const el = document.querySelector<HTMLButtonElement>(".wechat-run")!;
      expect(el.disabled).toBe(false);
      return el;
    });
    await fireEvent.click(document.querySelector<HTMLInputElement>(".wechat-skip")!);
    await fireEvent.click(runBtn);
    await vi.waitFor(() => {
      expect(lastInvoke("wechat_import_run")?.options).toMatchObject({
        outDir: "/persisted-dir",
        skipExisting: true,
      });
    });
  });
});

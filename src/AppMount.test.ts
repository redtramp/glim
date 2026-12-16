/**
 * App.svelte 挂载回归测试
 *
 * 覆盖两类已修复的缺陷：
 * 1. TDZ 崩溃：useSectionMarkers 必须在使用 useTabs() 之后创建。
 *    其构造会同步求值 headings derived，若 activeTab 尚未
 *    初始化将抛出 ReferenceError，导致整个应用启动即崩溃、大纲无法跳转。
 * 2. 多文档恢复：restoreTabs 并行读取、标签顺序稳定、后台标签延迟提取大纲、
 *    监听目录去重（启动变慢的根因）。
 *
 * Vue test-utils → Svelte 5 迁移要点：
 * - shallowMount(分离树 + 子组件打桩) → mount 到悬挂 target（分离树保留
 *   document 隔离；子组件全部真实渲染，故面板状态改经 LeftRail 点击驱动）
 * - wrapper.vm 内部状态断言 → DOM 读取（.search-overlay 样式）/ useTabs 单例
 * - VTU flushPromises → 本地 flushPromises（setImmediate 宏任务 + svelte tick）
 */
// setImmediate 由 Node 运行时提供（jsdom 不覆盖、@types/node 未安装），显式声明
declare function setImmediate(callback: () => void): unknown;

import { describe, it, expect, vi, beforeEach } from "vitest";
import { mount, unmount, tick } from "svelte";
import App from "./App.svelte";
import { useTabs } from "./composables/useTabs.svelte.ts";

// ---- localStorage mock（持久化依赖） ----
const mockStorage: Record<string, string> = {};
Object.defineProperty(globalThis, "localStorage", {
  value: {
    getItem: (k: string) => mockStorage[k] ?? null,
    setItem: (k: string, v: string) => {
      mockStorage[k] = v;
    },
    removeItem: (k: string) => {
      delete mockStorage[k];
    },
    clear: () => {
      for (const k in mockStorage) delete mockStorage[k];
    },
    get length() {
      return Object.keys(mockStorage).length;
    },
    key: (i: number) => Object.keys(mockStorage)[i] ?? null,
  },
});

// ---- Tauri API mocks ----
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: vi.fn(() => ({ onDragDropEvent: vi.fn(async () => () => {}) })),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: vi.fn(() => ({ onCloseRequested: vi.fn(async () => () => {}) })),
}));
vi.mock("@tauri-apps/plugin-fs", () => ({
  readTextFile: vi.fn(),
  writeTextFile: vi.fn(),
  exists: vi.fn(async () => false),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), save: vi.fn() }));
// 编辑器按需加载：用轻量替身替换真实 MarkdownEditor（避免在 jsdom 加载/初始化 CodeMirror），
// 同时可验证 App 首次进入编辑模式时动态 import 并渲染编辑器。
// 注意：app.css 上的运行时样式不依赖该 mock；路径须与 App 内动态 import 一致。
vi.mock("./components/MarkdownEditor.svelte", () =>
  import("./components/MarkdownEditorStub.svelte")
);

import { invoke } from "@tauri-apps/api/core";
import { readTextFile } from "@tauri-apps/plugin-fs";

const invokeMock = vi.mocked(invoke);
const readTextFileMock = vi.mocked(readTextFile);

async function defaultInvoke(cmd: string): Promise<unknown> {
  switch (cmd) {
    case "initial_open_file":
      return null;
    case "get_home_dir":
      return "/home/test";
    case "list_dir":
      return [];
    case "start_watch":
    case "stop_watch":
    case "watch_path":
      return null;
    case "check_pandoc":
      return { available: false, version: "", has_xelatex: false };
    case "check_pdf_engine":
      return null;
    default:
      return null;
  }
}

interface MountedApp {
  target: HTMLElement;
  unmount: () => void;
}

/** 悬挂树挂载：等价旧 shallowMount 的 document 隔离，document.querySelector 只命中测试构造元素 */
function mountApp(): MountedApp {
  const target = document.createElement("div");
  const app = mount(App, { target });
  let done = false;
  return {
    target,
    unmount: () => {
      if (done) return;
      done = true;
      unmount(app);
      target.remove();
    },
  };
}

/** 宏任务排空微任务链 + 刷新 Svelte 渲染（setImmediate 不被假计时器伪造）。
 *  多轮推进：markdown-it 兜底引擎现经动态 import 加载，需跨多个宏任务才 settle。 */
async function flushPromises(): Promise<void> {
  // 动态 import（markdown-it 兜底引擎 / 编辑器模块）由定时器宏任务驱动，
  // 需用真实 setTimeout 才能 settle；假计时器（仅伪造 setTimeout）下退回 setImmediate。
  const wait = vi.isFakeTimers()
    ? () => new Promise<void>((r) => setImmediate(r))
    : () => new Promise<void>((r) => setTimeout(r, 0));
  for (let i = 0; i < 20; i++) {
    await wait();
    await tick();
  }
}

/** 轮询等待条件成立（真实计时器下确定性等待异步续体完成）。
 *  固定次数的 flushPromises 在机器负载高时会过早返回，而恢复装配循环内含 await
 *  （激活标签提取大纲经动态 import），必须等条件成立再断言/卸载。 */
async function waitFor(cond: () => boolean, timeoutMs = 3000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!cond()) {
    if (Date.now() > deadline) return;
    await new Promise<void>((r) => setTimeout(r, 0));
    await tick();
  }
}

/** 假计时器下的推进：先刷新 Svelte 效果（rAF/结算计时已调度），再推时钟，再刷新 DOM */
async function advance(ms: number): Promise<void> {
  await tick();
  await vi.advanceTimersByTimeAsync(ms);
  await tick();
}

/** 点击 LeftRail 第 index 个按钮（LEFT_PANEL_META 顺序，分隔符非按钮不计入） */
function clickRailBtn(target: HTMLElement, index: number): void {
  const btns = target.querySelectorAll<HTMLButtonElement>(".left-rail-btn");
  btns[index]?.click();
}

/** 搜索浮层 left 内联样式（原 wrapper.vm.searchOverlayStyle.left 的等价 DOM 读取） */
function overlayStyleLeft(target: HTMLElement): string {
  return target.querySelector<HTMLElement>(".search-overlay")?.style.left ?? "";
}

// 顶层 beforeEach：对文件内所有 describe 生效（含下方基准测试），避免 mock 跨用例串扰
beforeEach(() => {
  for (const k in mockStorage) delete mockStorage[k];
  invokeMock.mockReset();
  invokeMock.mockImplementation(defaultInvoke);
  readTextFileMock.mockReset();
  // 标签存储是模块级单例（旧版为每用例新 Pinia 实例）：就地清空保证用例隔离
  const api = useTabs();
  api.tabs.splice(0, api.tabs.length);
  api.activeTabId = "";
});

describe("App.svelte 挂载", () => {
  it("应用可成功挂载（useSectionMarkers 不再触发 TDZ 崩溃）", async () => {
    const m = mountApp();
    await flushPromises();
    expect(m.target.querySelector(".app")).toBeTruthy();
    m.unmount();
  });

  it("多文档恢复：并行读取、顺序稳定、仅激活标签提取大纲、目录监听去重", async () => {
    mockStorage["glim-reader-tabs"] = JSON.stringify({
      paths: ["/docs/a.md", "/docs/b.md", "/docs/c.md"],
      activePath: "/docs/b.md",
    });
    readTextFileMock.mockImplementation(async (p: string | URL) => `# 标题 ${String(p)}\n\n正文内容。`);

    const m = mountApp();
    // 确定性等待恢复装配完成：装配循环为激活标签提取大纲含 await，
    // 固定次数 flush 在负载下会过早返回，导致中途卸载把续体写进共享 tabs 单例
    await waitFor(() => useTabs().tabs.length === 3);
    await flushPromises();

    // 所有持久化文件均被读取（并行）
    expect(readTextFileMock).toHaveBeenCalledTimes(3);

    const tabs = useTabs().tabs;
    expect(tabs.length).toBe(3);
    // 标签按上次会话顺序恢复
    expect(tabs.map((tb) => tb.path)).toEqual(["/docs/a.md", "/docs/b.md", "/docs/c.md"]);
    // 激活标签提取了大纲
    expect(tabs[1].headings.length).toBeGreaterThan(0);
    // 后台标签延迟提取（激活时才补，显著加快多文档启动）
    expect(tabs[0].headings.length).toBe(0);
    expect(tabs[2].headings.length).toBe(0);

    // 单一视图：正文即 CM6 编辑器（测试环境由 MarkdownEditorStub 替换），
    // 须落在 .viewer 容器内；不再有 markdown-it 渲染的 article.markdown-body
    expect(m.target.querySelector(".viewer .markdown-editor-stub")).toBeTruthy();

    // 同一目录 /docs 只注册一次 watch_path（去重）。
    // 恢复期间 watcher 尚未启动（watchFile 直接跳过），启动后 startWatching 统一注册一次；
    // 若无去重，恢复阶段会按文件数发出 N 次 IPC。
    const watchPathCalls = invokeMock.mock.calls.filter(([cmd]) => cmd === "watch_path");
    expect(watchPathCalls).toHaveLength(1);

    m.unmount();
  });

  it("恢复期间窗口关闭（onDestroy）：异步续体中止，不再装配标签", async () => {
    mockStorage["glim-reader-tabs"] = JSON.stringify({
      paths: ["/docs/a.md", "/docs/b.md"],
      activePath: "/docs/a.md",
    });
    // 让读取挂起，模拟恢复进行中用户关闭窗口
    const resolvers: Array<(v: string) => void> = [];
    readTextFileMock.mockImplementation(
      () => new Promise<string>((resolve) => { resolvers.push(resolve); })
    );

    const m = mountApp();
    // 读取已发起但未完成，此时卸载组件（等价于窗口关闭触发 onDestroy）
    await flushPromises();
    expect(resolvers).toHaveLength(2);
    m.unmount();
    // 全部读取完成后异步续体应检测 appDisposed 并中止装配
    resolvers.forEach((resolve) => resolve("# 迟到内容"));
    await flushPromises();

    // 标签未被装配：恢复中止而非继续写入已销毁实例
    expect(readTextFileMock).toHaveBeenCalledTimes(2);
    expect(useTabs().tabs.length).toBe(0);
  });

  it("关闭帮助/AI 面板后搜索框位置恢复（面板卸载延迟导致的残留偏移修复）", async () => {
    vi.useFakeTimers({
      toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame"],
    });
    let panelEl: HTMLElement | null = null;
    let m: MountedApp | null = null;
    try {
      // 构造一个带宽度的浮动面板元素，模拟面板驻留 DOM（FloatingPanel 关闭后 250ms 才真正卸载）
      panelEl = document.createElement("div");
      panelEl.className = "floating-panel left";
      Object.defineProperty(panelEl, "offsetWidth", { value: 320, configurable: true });
      document.body.appendChild(panelEl);

      m = mountApp();
      await flushPromises();

      // 打开帮助面板（LeftRail 第 14 个按钮）：搜索框让出面板宽度 40 + 320 + 20 = 380
      // （recalcSearchPosition 由 activeLeftPanel 变化触发，与 searchVisible 无关）
      clickRailBtn(m.target, 13);
      await advance(20); // rAF 重算
      expect(overlayStyleLeft(m.target)).toBe("380px");

      // 关闭面板：此刻面板仍驻留 DOM（250ms 卸载延迟未到），立即重算结果不变——
      // 这正是原缺陷的成因；若无延迟重算，偏移将永久残留
      clickRailBtn(m.target, 13);
      await advance(20);
      expect(overlayStyleLeft(m.target)).toBe("380px");

      // 面板完成卸载（250ms 后），300ms 结算重算应恢复原位 40 + 0 + 20 = 60
      document.body.removeChild(panelEl);
      panelEl = null;
      await advance(300);
      expect(overlayStyleLeft(m.target)).toBe("60px");

      m.unmount();
      m = null;
    } finally {
      panelEl?.remove();
      m?.unmount();
      vi.useRealTimers();
    }
  });

  it("快速关闭→再开→再关面板：结算计时以最后一次关闭为起点，偏移仍能恢复", async () => {
    vi.useFakeTimers({
      toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame"],
    });
    let panelEl: HTMLElement | null = null;
    let m: MountedApp | null = null;
    try {
      // 面板驻留 DOM 期间宽度保持 320（真实 FloatingPanel 由 unmountTimer 延迟 250ms 卸载）
      panelEl = document.createElement("div");
      panelEl.className = "floating-panel left";
      Object.defineProperty(panelEl, "offsetWidth", { value: 320, configurable: true });
      document.body.appendChild(panelEl);

      m = mountApp();
      await flushPromises();

      // 关 A（结算计时 300ms）→ 开 B → 关 B：应重置结算计时
      clickRailBtn(m.target, 13); // 开 help
      await advance(20);
      expect(overlayStyleLeft(m.target)).toBe("380px");
      clickRailBtn(m.target, 13); // 关 help（A）
      await advance(100);
      clickRailBtn(m.target, 11); // 开 ai（B）
      await advance(100);
      clickRailBtn(m.target, 11); // 关 ai（B）：重置结算计时
      await advance(20);
      expect(overlayStyleLeft(m.target)).toBe("380px");

      // 面板真正卸载后，最后一次关闭的 300ms 结算重算恢复原位
      document.body.removeChild(panelEl);
      panelEl = null;
      await advance(300);
      expect(overlayStyleLeft(m.target)).toBe("60px");

      m.unmount();
      m = null;
    } finally {
      panelEl?.remove();
      m?.unmount();
      vi.useRealTimers();
    }
  });
});

describe("单一视图挂载契约", () => {
  function seedActiveTab(): void {
    mockStorage["glim-reader-tabs"] = JSON.stringify({
      paths: ["/docs/a.md"],
      activePath: "/docs/a.md",
    });
    readTextFileMock.mockImplementation(async () => "# 标题\n\n正文内容。");
  }

  it("挂载即加载并渲染编辑器（无需进入编辑模式），无 markdown-it 预览分支", async () => {
    seedActiveTab();
    const m = mountApp();
    await flushPromises();
    // 单一视图：编辑器是正文唯一组件，onMount 主动 ensure 后即渲染
    await waitFor(() => Boolean(m.target.querySelector(".markdown-editor-stub")));
    const stub = m.target.querySelector(".markdown-editor-stub");
    expect(m.target.querySelector(".viewer .markdown-editor-stub")).toBeTruthy();
    expect(m.target.querySelector(".viewer article.markdown-body")).toBeNull();
    // 关键：restoreTabs 读到的文档内容必须真正传给编辑器（data-len = modelValue 长度），
    // 否则真机上正文会是空白。regression guard for 单一视图挂载时序。
    expect(Number(stub?.getAttribute("data-len"))).toBeGreaterThan(0);
    m.unmount();
  });

  it("点击编辑动作不卸载/重挂编辑器（二态切换已删除，bug1 根治）", async () => {
    seedActiveTab();
    const m = mountApp();
    await flushPromises();
    await waitFor(() => Boolean(m.target.querySelector(".markdown-editor-stub")));
    const firstEl = m.target.querySelector(".markdown-editor-stub");
    expect(firstEl).toBeTruthy();

    // LeftRail 第 9 个按钮 = 编辑（LEFT_PANEL_META 顺序：filetree..export,edit）
    // 单一视图下此动作只聚焦编辑器，不应触发组件切换
    clickRailBtn(m.target, 9);
    await flushPromises();
    expect(m.target.querySelector(".viewer .markdown-editor-stub")).toBe(firstEl);
    expect(m.target.querySelector(".viewer article.markdown-body")).toBeNull();
    m.unmount();
  });

  it("切换标签再切回：滚动位置由 tab.scrollTop 恢复，不跳回开头（bug1 单元级根治）", async () => {
    // 两个标签，验证 switchToTab 保存当前 scrollTop、激活标签变化时按 tab.scrollTop 恢复。
    // 阶段二删除了 pendingScrollTop=0 归零与行号映射，位置不再被重置。
    mockStorage["glim-reader-tabs"] = JSON.stringify({
      paths: ["/docs/a.md", "/docs/b.md"],
      activePath: "/docs/a.md",
    });
    readTextFileMock.mockImplementation(async () => "# 标题\n\n正文内容。");
    const m = mountApp();
    await flushPromises();
    await waitFor(() => Boolean(m.target.querySelector(".markdown-editor-stub")));
    const viewer = m.target.querySelector<HTMLElement>(".viewer")!;

    // 模拟用户滚到中部（直接写 tab.scrollTop，避开 onViewerScroll 的 400ms debounce）
    const api = useTabs();
    expect(api.tabs.length).toBe(2);
    api.tabs[0].scrollTop = 320;
    Object.defineProperty(viewer, "scrollTop", { value: 320, writable: true, configurable: true });

    // 切到第二个标签：新文档从顶部开始（模拟真实切换后滚动位置变化）
    api.activateTab(api.tabs[1].id);
    await flushPromises();
    viewer.scrollTop = 0;
    expect(viewer.scrollTop).toBe(0);

    // 切回第一个标签：应由 tab.scrollTop 恢复到 320，而非停在 0（bug1 根治判据）
    api.activateTab(api.tabs[0].id);
    await flushPromises();
    expect(viewer.scrollTop).toBe(320);
    m.unmount();
  });
});

describe("浮层 AI 面板接线", () => {
  function seedActiveTab(): void {
    mockStorage["glim-reader-tabs"] = JSON.stringify({
      paths: ["/docs/a.md"],
      activePath: "/docs/a.md",
    });
    readTextFileMock.mockImplementation(async () => "# 标题\n\n正文内容。");
  }

  it("点击左栏 AI 打开浮层内嵌面板（动作按钮已接线、无选区时选区动作禁用）", async () => {
    seedActiveTab();
    const m = mountApp();
    await flushPromises();

    // LeftRail 第 12 个按钮 = ai（LEFT_PANEL_META 顺序：…, edit, wechat-import, ai, …）
    clickRailBtn(m.target, 11);
    await flushPromises();

    expect(m.target.querySelector(".ai-inline")).toBeTruthy();
    expect(m.target.querySelector('[data-action="rewrite"]')).toBeTruthy();
    // 无选区时选区类动作禁用（选区经 setSelection 带入且为空）
    const summarize = m.target.querySelector<HTMLButtonElement>('[data-action="summarize"]');
    expect(summarize?.disabled).toBe(true);
    m.unmount();
  });
});

describe("微信导入接线", () => {
  it("点击左栏微信导入按钮打开导入对话框（动作按钮已接入默认浮动布局）", async () => {
    // 默认 invoke mock 对 wechat_import_check 返回 null：对话框须稳健兜底而非无限重试
    const m = mountApp();
    await flushPromises();

    // LeftRail 第 11 个按钮 = wechat-import（顺序：…, edit, wechat-import, ai, …）
    clickRailBtn(m.target, 10);
    await flushPromises();

    expect(m.target.querySelector("#wechat-import-dialog")).toBeTruthy();
    m.unmount();
  });
});

describe("restoreTabs 并发基准", () => {
  it("8 文件按 4 并发读取：结构性验证并发上限，读取耗时显著低于串行", async () => {
    const paths = Array.from({ length: 8 }, (_, i) => `/docs/f${i}.md`);
    mockStorage["glim-reader-tabs"] = JSON.stringify({
      paths,
      activePath: paths[0],
    });
    const DELAY = 80; // 每次读取模拟耗时（ms）
    let concurrent = 0;
    let maxConcurrent = 0;
    let readsDoneAt = 0;
    let readsCompleted = 0;
    let resolveAllReads!: () => void;
    const allReadsDone = new Promise<void>((resolve) => {
      resolveAllReads = resolve;
    });
    readTextFileMock.mockImplementation(async () => {
      concurrent += 1;
      maxConcurrent = Math.max(maxConcurrent, concurrent);
      await new Promise((r) => setTimeout(r, DELAY));
      concurrent -= 1;
      readsCompleted += 1;
      if (readsCompleted === paths.length) {
        readsDoneAt = performance.now();
        resolveAllReads();
      }
      return "# 标题\n\n正文内容。";
    });

    const start = performance.now();
    const m = mountApp();
    // 确定性等待：直到全部读取完成，而非固定时长（避免慢机器上误判）
    await allReadsDone;
    await flushPromises();
    const readPhaseMs = readsDoneAt - start;

    expect(readTextFileMock).toHaveBeenCalledTimes(paths.length);
    // 结构性断言：有界并发恰好为 4（串行会一直是 1）——并行读取的确定性证明
    expect(maxConcurrent).toBe(4);
    // 串行需 8×80=640ms；4 并发约 160ms。阈值取串行的 80%，对慢机器留有充分余量
    const serialEstimateMs = paths.length * DELAY;
    expect(readPhaseMs).toBeLessThan(serialEstimateMs * 0.8);
    // 输出基准数据，便于量化启动提速效果
    const speedup = serialEstimateMs / Math.max(readPhaseMs, 1);
    console.log(
      `[benchmark] 8 文件恢复读取阶段 ${readPhaseMs.toFixed(0)}ms（串行估算 ${serialEstimateMs}ms），` +
        `提速约 ${speedup.toFixed(1)}x，最大并发 ${maxConcurrent}`
    );

    m.unmount();
  });
});

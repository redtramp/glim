<script lang="ts">
  /**
   * MarkdownEditor.vue → .svelte 迁移要点:
   * - defineExpose({ focus, openSearch, ... }) → 顶层 `export function`，
   *   父级用 bind:this 取实例后直接调用（App.vue 的 editorRef.getTopVisibleLine 等）
   * - ref<HTMLElement | null> → $state + bind:this；view 保持普通 let（CodeMirror 非响应式）
   * - onMounted/onBeforeUnmount → onMount/onDestroy
   * - watch(modelValue) → $effect 内比较 view.state.doc 后再 replaceDoc
   * - watch(theme/readonly/overrides) → $effect + 首跑跳过（原 Vue watch 非 immediate）
   *   ⚠️ 必须在首跑 return 之前先读依赖，否则不会注册跟踪，之后永不重跑
   * - emit("update:modelValue"/"ready") → onUpdateModelValue/onReady
   * - 原来把 MutationObserver 挂在 host DOM 上清理，改为普通 let，行为等价
   * - scoped CSS → Tailwind（markdown-editor* 三个类在全局 CSS 中无消费方）
   */
  import { onMount, onDestroy } from "svelte";
  import { basicSetup } from "codemirror";
  import {
    Compartment,
    EditorSelection,
    EditorState,
    Prec,
    type ChangeSpec,
    type SelectionRange,
  } from "@codemirror/state";
  import { EditorView, keymap, drawSelection } from "@codemirror/view";
  import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
  import { tags as t } from "@lezer/highlight";
  import { indentWithTab } from "@codemirror/commands";
  import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
  import {
    getSearchQuery,
    gotoLine,
    openSearchPanel,
    search,
    searchKeymap,
    searchPanelOpen,
  } from "@codemirror/search";
  import { mkdir, writeFile } from "@tauri-apps/plugin-fs";
  import { useShortcuts } from "../composables/useShortcuts";
  import { livePreview, livePreviewAtomic } from "../composables/livePreview";
  import {
    livePreviewBlocks,
    livePreviewBlocksAtomic,
  } from "../composables/livePreviewBlocks";
  import { resolveTableWheel } from "../composables/editorWheel";

  interface Props {
    modelValue: string;
    readonly?: boolean;
    currentFile?: string;
    onUpdateModelValue?: (value: string) => void;
    onReady?: () => void;
    /** .cm-scroller（唯一滚动容器）滚动时通知父级 */
    onScroll?: () => void;
  }

  let {
    modelValue,
    readonly,
    currentFile,
    onUpdateModelValue,
    onReady,
    onScroll,
  }: Props = $props();

  let host: HTMLElement | null = $state(null);
  let searchCounter = $state({ visible: false, current: 0, total: 0 });
  let view: EditorView | null = null;
  let searchCounterTimer: number | null = null;

  const editableCompartment = new Compartment();
  const keymapCompartment = new Compartment();
  const shortcuts = useShortcuts();
  const { getBinding, toCodeMirror } = shortcuts;


  function editableExtension() {
    return EditorView.editable.of(!readonly);
  }

  function updateSearchCounter() {
    if (!view || !searchPanelOpen(view.state)) {
      searchCounter = { visible: false, current: 0, total: 0 };
      return;
    }
    const query = getSearchQuery(view.state);
    if (!query.valid || !query.search) {
      searchCounter = { visible: true, current: 0, total: 0 };
      return;
    }
    const selection = view.state.selection.main;
    const cursor = query.getCursor(view.state, 0, view.state.doc.length);
    let total = 0;
    let current = 0;
    let firstAfterSelection = 0;
    for (let next = cursor.next(); !next.done; next = cursor.next()) {
      total += 1;
      const match = next.value;
      if (match.from === selection.from && match.to === selection.to)
        current = total;
      if (!firstAfterSelection && match.from >= selection.from)
        firstAfterSelection = total;
    }
    if (!current) current = firstAfterSelection || (total ? 1 : 0);
    searchCounter = {
      visible: true,
      current,
      total,
    };
  }

  function scheduleSearchCounterUpdate() {
    if (!view) return;
    if (searchCounterTimer !== null) window.clearTimeout(searchCounterTimer);
    searchCounterTimer = window.setTimeout(() => {
      searchCounterTimer = null;
      updateSearchCounter();
    }, 80);
  }

  function focusSearchInput() {
    if (!view) return;
    window.requestAnimationFrame(() => {
      const root = view?.dom.parentElement ?? host;
      const input = root?.querySelector<HTMLInputElement>(
        '.cm-search [main-field="true"], .cm-search input[name="search"], .cm-search input'
      );
      input?.focus();
      input?.select();
      updateSearchCounter();
    });
  }

  function buildKeymap() {
    return Prec.highest(
      keymap.of([
        {
          key: toCodeMirror(getBinding("highlight")),
          run: () => wrapSelection("<mark>", "</mark>"),
        },
        { key: toCodeMirror(getBinding("bold")), run: () => wrapSelection("**") },
        {
          key: toCodeMirror(getBinding("italic")),
          run: () => wrapSelection("*"),
        },
        {
          key: toCodeMirror(getBinding("underline")),
          run: () => wrapSelection("<u>", "</u>"),
        },
        {
          key: toCodeMirror(getBinding("inline-code")),
          run: () => wrapSelection("`"),
        },
        {
          key: toCodeMirror(getBinding("find")),
          run: () => {
            openSearch();
            return true;
          },
        },
        {
          key: toCodeMirror(getBinding("replace")),
          run: () => {
            openReplace();
            return true;
          },
        },
      ])
    );
  }

  /** class 型语法高亮：basicSetup 的 defaultHighlightStyle 走 CM6 内部 style
   *  标签（.ͼN scope），真机 WebKitGTK 对该类规则不应用（与 theme 同根问题，
   *  见 app.css「CM6 编辑器样式」注）→ 高亮从未生效。改用 .tok-* 全局类，
   *  颜色在 app.css 以普通规则定义，跨引擎可靠。 */
  const markdownHighlight = HighlightStyle.define([
    { tag: t.heading1, class: "tok-h1" },
    { tag: t.heading2, class: "tok-h2" },
    { tag: t.heading3, class: "tok-h3" },
    { tag: t.heading4, class: "tok-h4" },
    { tag: t.heading5, class: "tok-h5" },
    { tag: t.heading6, class: "tok-h6" },
    { tag: t.strong, class: "tok-strong" },
    { tag: t.emphasis, class: "tok-em" },
    { tag: t.strikethrough, class: "tok-strike" },
    { tag: t.link, class: "tok-link" },
    { tag: t.url, class: "tok-url" },
    { tag: t.monospace, class: "tok-code" },
    { tag: t.quote, class: "tok-quote" },
    { tag: t.list, class: "tok-list" },
    { tag: t.keyword, class: "tok-kw" },
    { tag: t.string, class: "tok-str" },
    { tag: t.number, class: "tok-num" },
    { tag: t.comment, class: "tok-comment" },
  ]);

  function createEditor() {
    if (!host) return;
    view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: modelValue,
        extensions: [
          basicSetup,
          drawSelection(),
          // class 型高亮（见 markdownHighlight 注），后置覆盖 basicSetup 的默认
          syntaxHighlighting(markdownHighlight),
          // 必须用 markdownLanguage（含 GFM）而非裸 markdown()：后者不解析
          // 删除线 / 表格 / 任务列表节点，livePreview 的对应装饰会在真机上静默失效。
          markdown({ base: markdownLanguage }),
          livePreview,
          livePreviewAtomic,
          // 块级富渲染（公式/表格/mermaid）：单一视图收敛后旧阅读模式的这三类
          // markdown-it 渲染丢失，由 widget 整块替换恢复（光标在内露源码）
          livePreviewBlocks,
          livePreviewBlocksAtomic,
          search({ top: true }),
          keymapCompartment.of(buildKeymap()),
          keymap.of([indentWithTab, ...searchKeymap]),
          editableCompartment.of(editableExtension()),
          EditorView.lineWrapping,
          EditorView.updateListener.of((update) => {
            if (update.docChanged) {
              onUpdateModelValue?.(update.state.doc.toString());
            }
            if (
              update.docChanged ||
              update.selectionSet ||
              update.transactions.length
            ) {
              scheduleSearchCounterUpdate();
            }
          }),
        ],
      }),
    });
    onReady?.();
    updateSearchCounter();
  }

  function replaceDoc(value: string) {
    if (!view) return;
    view.dispatch({
      changes: {
        from: 0,
        to: view.state.doc.length,
        insert: value,
      },
    });
  }

  function wrapSelection(prefix: string, suffix = prefix) {
    if (!view) return false;
    const state = view.state;
    const changes: ChangeSpec[] = [];
    const ranges: SelectionRange[] = [];
    let offset = 0;
    for (const range of state.selection.ranges) {
      const selected = state.sliceDoc(range.from, range.to);
      const insert = `${prefix}${selected}${suffix}`;
      changes.push({ from: range.from, to: range.to, insert });
      const from = range.from + offset + prefix.length;
      const to = from + selected.length;
      ranges.push(
        selected ? EditorSelection.range(from, to) : EditorSelection.cursor(from)
      );
      offset += prefix.length + suffix.length;
    }
    view.dispatch({
      changes,
      selection: EditorSelection.create(ranges),
      scrollIntoView: true,
      userEvent: "input",
    });
    view.focus();
    return true;
  }

  /** 父级经 bind:this 调用：暴露为组件导出方法 */
  export function focus() {
    view?.focus();
  }

  export function openSearch() {
    if (!view) return;
    openSearchPanel(view);
    focusSearchInput();
  }

  export function openReplace() {
    openSearch();
  }

  export function goToLine() {
    if (!view) return;
    gotoLine(view);
  }

  export function getTopVisibleLine(): number {
    if (!view) return 1;
    const scroller = view.scrollDOM;
    const block = view.lineBlockAtHeight(scroller.scrollTop);
    return view.state.doc.lineAt(block.from).number;
  }

  /** CM6 正文 DOM（.cm-content）：批注 / AI 选区判定用，取代已删除的 markdown-it article。 */
  export function getContentElement(): HTMLElement | null {
    return view?.contentDOM ?? null;
  }

  /** 把 DOM 选区 Range 映射为 1-based 源码行范围（CM6 位置体系）。
   *  posAtDOM 返回的是原始 doc 偏移（不受 livePreview 装饰影响），行号精确。 */
  export function resolveSourceLines(range: Range): [number, number] | null {
    if (!view) return null;
    const v = view;
    try {
      const from = v.posAtDOM(range.startContainer, range.startOffset);
      const to = v.posAtDOM(range.endContainer, range.endOffset);
      const a = v.state.doc.lineAt(Math.min(from, to)).number;
      const b = v.state.doc.lineAt(Math.max(from, to)).number;
      return [Math.min(a, b), Math.max(a, b)];
    } catch {
      // DOM 节点不属于当前视图（选区落在别处）→ 无法映射
      return null;
    }
  }

  /**
   * 外部滚动容器（section）滚动时显式触发 CM6 重新测量视口。
   * CM6 自身的 listenForScroll 只在挂载时沿祖先链判定一次可滚祖先，
   * 挂载初期 section 无内容（scrollHeight==clientHeight）会被漏判，
   * 导致滚动后视口不更新、spacer 区域空白（真机实证 vp 固定在 475-623）。
   */
  export function requestMeasure(): void {
    view?.requestMeasure();
  }

  /** 唯一滚动容器（.cm-scroller）：App 的滚动保存/恢复/书签/TOC 统一经此读写 */
  export function getScrollElement(): HTMLElement | null {
    return view?.scrollDOM ?? null;
  }

  /** 供 TOC / 章节标记换算「源码行号 ↔ 滚动位置」；编辑器未挂载时返回 null。 */
  export function getLinePositionSource(): import("../composables/useSectionMarkers.svelte.ts").LinePositionSource | null {
    if (!view) return null;
    const v = view;
    return {
      lineTop(line: number): number | null {
        if (line < 1 || line > v.state.doc.lines) return null;
        return v.lineBlockAt(v.state.doc.line(line).from).top;
      },
      lineAtTop(top: number): number {
        const block = v.lineBlockAtHeight(Math.max(0, top));
        return v.state.doc.lineAt(block.from).number;
      },
    };
  }

  export function scrollToLine(line: number) {
    if (!view) return;
    const target = Math.min(Math.max(1, line), view.state.doc.lines);
    const pos = view.state.doc.line(target).from;
    view.dispatch({
      selection: { anchor: pos },
      effects: EditorView.scrollIntoView(pos, { y: "start" }),
    });
    view.focus();
  }

  function formatTimestamp(d: Date): string {
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}-${pad(d.getHours())}${pad(d.getMinutes())}${pad(d.getSeconds())}`;
  }

  function getImageDir(filePath: string): string {
    const normalized = filePath.replace(/\\/g, "/");
    const i = normalized.lastIndexOf("/");
    const baseDir = i < 0 ? "" : normalized.slice(0, i);
    return baseDir ? `${baseDir}/images` : "images";
  }

  function handlePaste(e: ClipboardEvent) {
    if (!currentFile || !view) return;
    const items = e.clipboardData?.items;
    if (!items) return;
    for (const item of items) {
      if (item.type.startsWith("image/")) {
        const file = item.getAsFile();
        if (file) {
          e.preventDefault();
          const pos = view.state.selection.main.from;
          void insertPastedImage(file, pos);
          return;
        }
      }
    }
  }

  async function insertPastedImage(file: File, pos: number) {
    if (!view) return;
    try {
      const ext = file.type
        ? (file.type.split("/")[1] || "png").toLowerCase()
        : "png";
      const fileName = `paste-${formatTimestamp(new Date())}.${ext}`;
      const imageDir = getImageDir(currentFile || "");
      await mkdir(imageDir, { recursive: true });
      const bytes = new Uint8Array(await file.arrayBuffer());
      await writeFile(`${imageDir}/${fileName}`, bytes);
      const markdown = `![](images/${fileName})\n`;
      view.dispatch({
        changes: { from: pos, insert: markdown },
        selection: { anchor: pos + markdown.length },
      });
      view.focus();
    } catch (err) {
      console.error("paste image failed", err);
    }
  }

  /* 单一视图：外层 section 是唯一滚动容器，其 onscroll 由 App 直接监听；
     组件内不接管 wheel / scroll（单一滚动容器下原生 wheel 已验证可用）。 */
  /** .cm-scroller 的 scroll 转发给父级（保存滚动位置/TOC 用）；视口由 CM6 自己维护 */
  function handleScrollerScroll(): void {
    onScroll?.();
  }

  /**
   * wheel → scrollIntoView 驱动滚动（WebKitGTK 嵌套滚动原生 wheel 失效的兜底）。
   * 直接把 deltaY 换算为目标行并 dispatch scrollIntoView：视口重算与滚动由
   * CM6 一体完成，不存在「先写 scrollTop 再补视口」的两套状态打架
   * （分别试过二者，真机实证：scrollTop 与视口互相拖拽锁死 / 视口不更新）。
   */
  function handleWheel(e: WheelEvent): void {
    if (!view) return;
    e.preventDefault();
    const scroller = view.scrollDOM;
    // DOM_DELTA_LINE=1 每单位约一行(16px)；DOM_DELTA_PAGE=2 按视口高
    const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? scroller.clientHeight : 1;
    const maxTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
    const maxLeft = Math.max(0, scroller.scrollWidth - scroller.clientWidth);
    // WebKitGTK/Wayland 下嵌套滚动的原生 wheel 失效（tauri#14427），直接写
    // scrollTop。CM6 视口本会随 scroller 的 scroll 事件更新——此前视口冻结的
    // 真因是跨行 block widget 撑坏 heightMap（见 livePreviewBlocks），已修复。
    // 不要再叠加 scrollIntoView/selection 强推视口：那会与用户滚动互相拖拽锁死。
    const table = resolveTableWheel(e, host);
    if (!table.vertical) return;
    scroller.scrollTop = Math.min(Math.max(0, scroller.scrollTop + e.deltaY * unit), maxTop);
    // 表格已消费横向增量时，不再叠加到 scroller，避免整页横向抖动
    if (!table.horizontal) {
      scroller.scrollLeft = Math.min(Math.max(0, scroller.scrollLeft + e.deltaX * unit), maxLeft);
    }
  }

  onMount(() => {
    createEditor();
    host?.addEventListener("paste", handlePaste, true);
    // 内部滚动架构（Obsidian 同款）：.cm-scroller 是唯一滚动容器。
    // WebKitGTK/Wayland 下嵌套滚动的原生 wheel 失效（tauri#14427），在 host 上
    // 捕获 wheel 直接换算 scroller.scrollTop——不依赖「先试原生再判定」，行为
    // 各平台一致；外部滚动方案已实证不可行（CM6 viewportIsAppropriate 对
    // 「视口含文档开头」恒真，公开 API 无法无副作用重设视口）。
    if (view) {
      view.scrollDOM.setAttribute("data-scroll-root", "true");
      host?.addEventListener("wheel", handleWheel, { passive: false });
      view.scrollDOM.addEventListener("scroll", handleScrollerScroll, { passive: true });
    }
  });

  onDestroy(() => {
    host?.removeEventListener("paste", handlePaste, true);
    host?.removeEventListener("wheel", handleWheel);
    view?.scrollDOM.removeEventListener("scroll", handleScrollerScroll);
    view?.destroy();
    view = null;
    if (searchCounterTimer !== null) {
      window.clearTimeout(searchCounterTimer);
      searchCounterTimer = null;
    }
  });

  /* 外部 modelValue → 文档（比较后再 dispatch，避免自触发循环） */
  $effect(() => {
    const value = modelValue;
    if (!view || value === view.state.doc.toString()) return;
    replaceDoc(value);
  });

  /* 只读开关：原 watch 非 immediate */
  let readonlySynced = false;
  $effect(() => {
    readonly;
    if (!readonlySynced) {
      readonlySynced = true;
      return;
    }
    view?.dispatch({ effects: editableCompartment.reconfigure(editableExtension()) });
  });

  /* 快捷键覆盖变化 → 重建 keymap；store 总是整体替换 overrides 对象，浅读即可跟踪 */
  let overridesSynced = false;
  $effect(() => {
    shortcuts.overrides;
    if (!overridesSynced) {
      overridesSynced = true;
      return;
    }
    view?.dispatch({ effects: keymapCompartment.reconfigure(buildKeymap()) });
  });
</script>

<!-- 阅读版心：与旧 MarkdownView 的 article 一致（居中 + max-width + 水平内边距），
     否则单一视图内容贴窗口左缘、被悬浮 LeftRail 遮住每行首字 -->
<div class="markdown-editor-shell relative h-full min-h-0 w-full">
  <div class="markdown-editor h-full min-h-0" bind:this={host}></div>
  {#if searchCounter.visible}
    <div class="editor-find-counter pointer-events-none absolute top-[58px] right-4 z-[8] min-w-[44px] rounded-[6px] border border-border bg-toolbar px-2 py-1 text-center text-[12px] tabular-nums text-fg-muted shadow-[0_4px_12px_rgba(0,0,0,0.12)]">{searchCounter.current}/{searchCounter.total}</div>
  {/if}
</div>

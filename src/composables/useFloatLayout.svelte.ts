export type LeftPanelID =
  | "filetree"
  | "history"
  | "search"
  | "annotations"
  | "bookmark"
  | "edit"
  | "new-file"
  | "open-file"
  | "open-folder"
  | "export"
  | "wechat-import"
  | "ai"
  | "settings"
  | "help"
  | "locale-toggle"
  | "theme-toggle";

export interface LeftPanelMeta {
  id: LeftPanelID;
  labelKey: string;
  group: "navigation" | "content" | "tools" | "actions";
}

export const LEFT_PANEL_META: LeftPanelMeta[] = [
  { id: "filetree", labelKey: "float.filetree", group: "navigation" },
  { id: "history", labelKey: "float.history", group: "navigation" },
  { id: "search", labelKey: "float.search", group: "content" },
  { id: "annotations", labelKey: "float.annotations", group: "content" },
  { id: "bookmark", labelKey: "float.bookmark", group: "content" },
  { id: "new-file", labelKey: "float.newFile", group: "actions" },
  { id: "open-file", labelKey: "float.openFile", group: "actions" },
  { id: "open-folder", labelKey: "float.openFolder", group: "actions" },
  { id: "export", labelKey: "float.export", group: "actions" },
  { id: "edit", labelKey: "float.editToggle", group: "actions" },
  { id: "wechat-import", labelKey: "float.wechatImport", group: "actions" },
  { id: "ai", labelKey: "float.ai", group: "tools" },
  { id: "settings", labelKey: "float.settings", group: "tools" },
  { id: "help", labelKey: "float.help", group: "tools" },
  { id: "locale-toggle", labelKey: "float.localeToggle", group: "tools" },
  { id: "theme-toggle", labelKey: "float.themeToggle", group: "tools" },
];

/** 动作类面板 ID（不展开浮层，直接执行动作） */
// eslint-disable-next-line svelte/prefer-svelte-reactivity -- 只读常量集合，永不变更，无需响应式
export const ACTION_PANEL_IDS: ReadonlySet<LeftPanelID> = new Set([
  "locale-toggle",
  "theme-toggle",
  "new-file",
  "open-file",
  "open-folder",
  "export",
  "edit",
  "wechat-import",
]);

const CLOSE_EXEMPT_SELECTORS =
  ".floating-panel, .left-rail, .menu-overlay, .context-menu, .context-menu-overlay, .annotation-toolbar, .search-overlay";

export function useFloatLayout() {
  // 旧 vue reactive() → 函数级 $state（保留 per-call 实例语义）
  const state = $state({
    activeLeftPanel: null as LeftPanelID | null,
    // eslint-disable-next-line svelte/prefer-svelte-reactivity -- 初始值；后续写入走整体重赋值，字段赋值可触发依赖
    leftPanelLoaded: new Set<LeftPanelID>(),
  });

  let globalClickHandler: ((e: MouseEvent) => void) | null = null;

  function openPanel(id: LeftPanelID): void {
    // eslint-disable-next-line svelte/prefer-svelte-reactivity -- 整体重赋值可触发字段依赖，无需 SvelteSet
    state.leftPanelLoaded = new Set(state.leftPanelLoaded).add(id);
    state.activeLeftPanel = state.activeLeftPanel === id ? null : id;
  }

  function closePanel(): void {
    state.activeLeftPanel = null;
  }

  function onOutsideClick(e: MouseEvent): void {
    const target = e.target as HTMLElement;
    if (target.closest(CLOSE_EXEMPT_SELECTORS)) return;
    closePanel();
  }

  function bindGlobalClick(): void {
    if (globalClickHandler) return;
    globalClickHandler = onOutsideClick;
    document.addEventListener("click", globalClickHandler, false);
  }

  function unbindGlobalClick(): void {
    if (!globalClickHandler) return;
    document.removeEventListener("click", globalClickHandler, false);
    globalClickHandler = null;
  }

  return {
    state,
    openPanel,
    closePanel,
    bindGlobalClick,
    unbindGlobalClick,
  };
}

/**
 * 块级富渲染（公式 / 表格 / mermaid）的装饰计算与 widget。
 *
 * 背景：单一 CM6 视图收敛后，旧阅读模式经 markdown-it 渲染的公式/表格/mermaid
 * 在编辑器内丢失（livePreview 只覆盖行内样式/标题/引用/代码块等）。本模块以
 * 「block widget 整块替换源码区间」的方式恢复这三类富渲染：
 * - 光标不在区间内 → 整块替换为渲染结果（KaTeX / <table> / mermaid SVG）；
 * - 光标在区间内   → 撤回 widget 露出源码，保证可编辑（与 livePreview 同一原则）。
 *
 * 渲染结果**必须经 state 进入装饰系统**（widget 携带 rendered 字段，异步渲染
 * 完成后写模块缓存并 dispatch 空事务触发装饰重算）——widget 内部直接改 DOM
 * 会让 CM6 的高度测量表失效（真机实测：滚到 widget 区视口空白）。
 *
 * 与 livePreview 的分工：livePreview 处理 Lezer 语法树覆盖的构造（行内/标题/
 * 引用/代码块/列表/图片/任务）；本模块处理 Lezer markdown 语法树**不建模**的
 * 构造（行内/块级公式为纯文本扫描；表格为 GFM 行扫描；mermaid 为围栏语言判定）。
 */
import { EditorState, RangeSet, type Range } from "@codemirror/state";
import {
  Decoration,
  EditorView,
  ViewPlugin,
  WidgetType,
  type DecorationSet,
  type ViewUpdate,
} from "@codemirror/view";
import {
  renderMathToString,
  renderMermaidToString,
} from "./useMarkdown";

/** widget 容器 class，统一命名避免样式硬编码 */
export const LPB_CLASS = {
  math: "cm-lpb-math",
  table: "cm-lpb-table",
  mermaid: "cm-lpb-mermaid",
} as const;

/* ============ 渲染结果缓存与重算通知 ============ */

const mathHtmlCache = new Map<string, string>();
const mermaidHtmlCache = new Map<string, string>();
const tableHtmlCache = new Map<string, string>();

/** 由 livePreviewBlocks ViewPlugin 注册：异步渲染完成后 dispatch 空事务触发装饰重算 */
let notifyRendered: (() => void) | null = null;

function mathCacheKey(expr: string, display: boolean): string {
  return (display ? "d" : "i") + "\u0000" + expr;
}

/** markdown-it 实例懒加载（动态 import，与主线程兜底路径同源） */
let tableMdPromise: Promise<any> | null = null;
function tableMd(): Promise<any> {
  if (!tableMdPromise) {
    tableMdPromise = import("./markdownEngine").then((m) => m.createMarkdownIt());
  }
  return tableMdPromise;
}

async function renderTableToString(source: string): Promise<string> {
  const md = await tableMd();
  return md.render(source) as string;
}

/* ============ 公式 ============ */

/**
 * 公式 widget：rendered 为空时显示源码占位并发起异步渲染；
 * 渲染结果写缓存后 notifyRendered 触发装饰重算，新 widget 携带 rendered 重建 DOM。
 */
export class MathWidget extends WidgetType {
  constructor(
    readonly expr: string,
    readonly display: boolean,
    readonly rendered: string,
  ) {
    super();
  }

  eq(other: MathWidget): boolean {
    return (
      other.expr === this.expr &&
      other.display === this.display &&
      other.rendered === this.rendered
    );
  }

  toDOM(): HTMLElement {
    const wrap = document.createElement("span");
    wrap.className = LPB_CLASS.math;
    // displayMode 公式在行内 replace 上下文里需按块布局，否则多行公式重叠
    if (this.display) {
      wrap.style.display = "block";
      wrap.style.width = "100%";
    }
    if (this.rendered) {
      wrap.innerHTML = this.rendered;
      return wrap;
    }
    // 占位为源码（含围栏符号），避免空白；渲染完成后经缓存重算替换
    wrap.textContent = this.display ? `$$${this.expr}$$` : `$${this.expr}$`;
    const key = mathCacheKey(this.expr, this.display);
    void renderMathToString(this.expr, this.display)
      .then((html) => {
        mathHtmlCache.set(key, html);
        notifyRendered?.();
      })
      .catch(() => {
        mathHtmlCache.set(key, escapeHtml(this.expr));
        notifyRendered?.();
      });
    return wrap;
  }

  ignoreEvent(): boolean {
    return false;
  }

  get estimatedHeight(): number {
    // display 公式（KaTeX .katex-display 含上下 1em margin）远高于普通行；
    // 估计偏小会让 CM6 按默认行高布局导致多行公式重叠
    return this.display ? 160 : 32;
  }
}

/* ============ 表格 ============ */

/** 表格 widget：html 为 markdown-it 渲染的 <table>；空时源码占位 + 异步渲染 */
export class TableWidget extends WidgetType {
  constructor(
    readonly source: string,
    readonly rendered: string,
  ) {
    super();
  }

  eq(other: TableWidget): boolean {
    return other.source === this.source && other.rendered === this.rendered;
  }

  toDOM(): HTMLElement {
    const wrap = document.createElement("div");
    wrap.className = LPB_CLASS.table;
    // 仅设最小高度（按源码行数估计）：异步渲染完成后由 CM6 重新测量，
    // 内容更高时自然撑开，避免在表格内部出现纵向滚动条。
    wrap.style.minHeight = this.estimatedHeight + "px";
    if (this.rendered) {
      // html 来自本地 markdown-it 渲染（非外部可注入通道），与旧阅读模式一致
      wrap.innerHTML = this.rendered;
      return wrap;
    }
    wrap.textContent = this.source;
    void renderTableToString(this.source)
      .then((html) => {
        tableHtmlCache.set(this.source, html);
        notifyRendered?.();
      })
      .catch(() => {
        /* 引擎加载失败：保持源码回退 */
      });
    return wrap;
  }

  ignoreEvent(): boolean {
    return false;
  }

  /** 恒定外层高度：表头+分隔+数据行，每行约 38px */
  get estimatedHeight(): number {
    return 16 + this.source.split("\n").length * 38;
  }
}

/* ============ mermaid ============ */

/** mermaid widget：rendered 为 sanitize 后的 SVG；空时源码占位 + 异步渲染 */
export class MermaidWidget extends WidgetType {
  constructor(
    readonly code: string,
    readonly rendered: string,
  ) {
    super();
  }

  eq(other: MermaidWidget): boolean {
    return other.code === this.code && other.rendered === this.rendered;
  }

  toDOM(): HTMLElement {
    const wrap = document.createElement("div");
    wrap.className = LPB_CLASS.mermaid;
    // 不设固定高度：图表高度差异大（时序图可达数百 px），固定 240px 会裁掉
    // 图的下半部分（真机实证"图形只显示一半"）。占位期无高度（源码文本撑起），
    // SVG 渲染完成后由 notifyRendered→requestMeasure 重测真实高度。
    if (this.rendered) {
      wrap.innerHTML = this.rendered;
      return wrap;
    }
    wrap.textContent = this.code;
    void renderMermaidToString(this.code)
      .then((svg) => {
        mermaidHtmlCache.set(this.code, svg);
        notifyRendered?.();
      })
      .catch(() => {
        mermaidHtmlCache.set(
          this.code,
          `<pre class="mermaid-error">Mermaid: ${escapeHtml(this.code)}</pre>`,
        );
        notifyRendered?.();
      });
    return wrap;
  }

  ignoreEvent(): boolean {
    return false;
  }

  get estimatedHeight(): number {
    return 240;
  }
}

/** HTML 转义（渲染失败回退用） */
function escapeHtml(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

/* ============ 区间扫描 ============ */

interface BlockRange {
  from: number;
  to: number;
  widget: WidgetType | null;
  /** block widget（独占行）；行内公式为 false */
  block: boolean;
  /**
   * 'widget' = 以 widget 替换该区间；'hide' = 用空 replace 隐藏该区间（源码保留）；
   * 'insert' = 在该位置插入 block widget（不替换行，CM6 为其分配独立块行）。
   * 块级公式跨行时使用 insert + hide：widget 独立成块，高度测量健壮。
   */
  kind?: "widget" | "hide" | "insert";
  /** 整块范围（光标落入时全部撤回，露源码可编辑）；默认等于自身区间 */
  region?: { from: number; to: number };
}

/**
 * 行内公式：扫描 $...$。定界规则（与 markdown-it 数学插件惯例一致）：
 * - 开 $ 前非反斜杠（转义）、后非空白、非 $$ 起点（块级另扫）；
 * - 闭 $ 前非空白、非反斜杠；内容非空。
 * occupied 为已占用的块级区间（表格/mermaid/块公式），行内公式不与其重叠
 * （如表格单元格里的价格 $1.20 不应被当成公式）。
 */
function scanInlineMath(
  state: EditorState,
  out: BlockRange[],
  occupied: BlockRange[],
): void {
  const doc = state.doc;
  for (let ln = 1; ln <= doc.lines; ln++) {
    const line = doc.line(ln);
    const text = line.text;
    let i = 0;
    while (i < text.length) {
      const ch = text[i];
      if (ch !== "$" || (i > 0 && text[i - 1] === "\\")) {
        i += 1;
        continue;
      }
      // 块级 $$ 由 scanBlockMath 处理，行内扫描跳过 $$ 起点
      if (text[i + 1] === "$") {
        i += 2;
        continue;
      }
      // 开定界符后不能是空白
      if (/\s/.test(text[i + 1] ?? "")) {
        i += 1;
        continue;
      }
      let close = -1;
      for (let j = i + 1; j < text.length; j++) {
        if (text[j] !== "$" || text[j - 1] === "\\" || /\s/.test(text[j - 1])) continue;
        close = j;
        break;
      }
      if (close < 0) {
        i += 1;
        continue;
      }
      const from = line.from + i;
      const to = line.from + close + 1;
      // 与块级区间重叠 → 放弃（块 widget 整块接管）
      if (occupied.some((b) => from < b.to && b.from < to)) {
        i = close + 1;
        continue;
      }
      const expr = text.slice(i + 1, close);
      out.push({
        from,
        to,
        widget: new MathWidget(expr, false, mathHtmlCache.get(mathCacheKey(expr, false)) ?? ""),
        block: false,
        kind: "widget",
      });
      i = close + 1;
    }
  }
}

/** 块级公式：$$ 起行到 $$ 止行（含）整块替换；未闭合保留源码 */
function scanBlockMath(state: EditorState, out: BlockRange[]): void {
  const doc = state.doc;
  let ln = 1;
  while (ln <= doc.lines) {
    if (doc.line(ln).text.trim() !== "$$") {
      ln += 1;
      continue;
    }
    const start = ln;
    let end = -1;
    for (let j = ln + 1; j <= doc.lines; j++) {
      if (doc.line(j).text.trim() === "$$") {
        end = j;
        break;
      }
    }
    if (end < 0) return; // 未闭合：保留源码，不产出
    const expr = doc
      .sliceString(doc.line(start).to, doc.line(end).from)
      .replace(/^\n|\n$/g, "");

    /**
     * CM6 6.43 缺陷规避（Chrome + 真机实证）：
     *  - 跨行 `Decoration.replace({block:true})` 承载高 KaTeX widget 时滚动会
     *    在相邻行注入 ~5000px 虚假高度、视口冻结；
     *  - 单行 `block:false` replace 虽不膨胀，但 displayMode 的多行公式
     *    （aligned/matrix）在行内上下文里渲染会重叠错乱。
     * 正解：用**插入式 block widget**（Decoration.widget block:true）独立成块，
     * 原文所有行用空 replace 隐藏。插入式 widget 的高度由 CM6 按块正常测量，
     * 不经过 replace 的 heightMap 折叠逻辑，既不膨胀也不挤压。
     */
    const region = { from: doc.line(start).from, to: doc.line(end).to };
    // 首非空内容行挂渲染 widget（单行 block:false），其余行 hide
    let widgetLine = -1;
    for (let j = start + 1; j < end; j++) {
      if (doc.line(j).text.trim()) { widgetLine = j; break; }
    }
    for (let j = start; j <= end; j++) {
      const line = doc.line(j);
      if (j === widgetLine) {
        out.push({
          from: line.from,
          to: line.to,
          widget: new MathWidget(expr, true, mathHtmlCache.get(mathCacheKey(expr, true)) ?? ""),
          block: false,
          kind: "widget",
          region,
        });
      } else {
        out.push({ from: line.from, to: line.to, widget: null, block: false, kind: "hide", region });
      }
    }
    ln = end + 1;
  }
}

/** mermaid：```mermaid 围栏到闭合 ``` 整块替换（代码不含围栏行）；未闭合保留源码 */
function scanMermaid(state: EditorState, out: BlockRange[]): void {
  const doc = state.doc;
  let ln = 1;
  while (ln <= doc.lines) {
    if (doc.line(ln).text.trim().toLowerCase() !== "```mermaid") {
      ln += 1;
      continue;
    }
    let end = -1;
    for (let j = ln + 1; j <= doc.lines; j++) {
      if (doc.line(j).text.trim() === "```") {
        end = j;
        break;
      }
    }
    if (end < 0) return; // 未闭合：保留源码
    const code = doc
      .sliceString(doc.line(ln).to, doc.line(end).from)
      .replace(/^\n|\n$/g, "");
    // 与块级公式同理：跨行 block replace + 高 SVG 会膨胀 heightMap。
    // widget 必须挂在**首个非空内容行**（而非围栏行）：围栏行被 livePreview
    // 的 fenced-code 装饰占用，二者冲突会让 CM6 丢弃 mermaid widget（实测
    // .cm-lpb-mermaid 节点完全不出现）。其余行 hide。
    const region = { from: doc.line(ln).from, to: doc.line(end).to };
    let widgetLine = -1;
    for (let j = ln + 1; j < end; j++) {
      if (doc.line(j).text.trim()) {
        widgetLine = j;
        break;
      }
    }
    for (let j = ln; j <= end; j++) {
      const line = doc.line(j);
      if (j === widgetLine) {
        out.push({
          from: line.from,
          to: line.to,
          widget: new MermaidWidget(code, mermaidHtmlCache.get(code) ?? ""),
          block: false,
          kind: "widget",
          region,
        });
      } else {
        out.push({
          from: line.from,
          to: line.to,
          widget: null,
          block: false,
          kind: "hide",
          region,
        });
      }
    }
    ln = end + 1;
  }
}

/** 分隔行判定：|---|---:| 形式（每格仅 - 与 : 且至少一个 -） */
function isTableDelimiter(text: string): boolean {
  const t = text.trim();
  if (!t.includes("|") || !t.includes("-")) return false;
  const cells = t.replace(/^\|/, "").replace(/\|$/, "").split("|");
  return cells.every((c) => c.trim().length > 0 && /^:?-+:?$/.test(c.trim()));
}

/** GFM 表格：表头行 + 分隔行 + 若干数据行，整块替换为 markdown-it 渲染的 <table> */
function scanTables(state: EditorState, out: BlockRange[]): void {
  const doc = state.doc;
  let ln = 1;
  while (ln <= doc.lines) {
    const header = doc.line(ln).text;
    const delim = ln + 1 <= doc.lines ? doc.line(ln + 1).text : "";
    if (!header.trim().includes("|") || !isTableDelimiter(delim)) {
      ln += 1;
      continue;
    }
    let end = ln + 1;
    while (end + 1 <= doc.lines && doc.line(end + 1).text.trim().includes("|")) {
      end += 1;
    }
    const source = doc.sliceString(doc.line(ln).from, doc.line(end).to);
    // 统一规避跨行 block replace 的 heightMap 膨胀：首行挂 widget，其余行 hide
    const region = { from: doc.line(ln).from, to: doc.line(end).to };
    out.push({
      from: doc.line(ln).from,
      to: doc.line(ln).to,
      widget: new TableWidget(source, tableHtmlCache.get(source) ?? ""),
      block: false,
      kind: "widget",
      region,
    });
    for (let j = ln + 1; j <= end; j++) {
      const line = doc.line(j);
      out.push({
        from: line.from,
        to: line.to,
        widget: null,
        block: false,
        kind: "hide",
        region,
      });
    }
    ln = end + 1;
  }
}

/* ============ 装饰构建 ============ */

export interface BlockDecorations {
  decorations: DecorationSet;
  atomicRanges: RangeSet<Decoration>;
}

/**
 * 计算块级富渲染装饰。光标落在区间内（含边界）时撤回该区间 widget，露源码可编辑。
 * 区间互不重叠（行内公式不跨行、块级构造按行扫描互斥），Decoration.set 要求有序。
 */
export function buildBlockDecorations(state: EditorState): BlockDecorations {
  // 块级区间先扫（表格/mermaid/块公式），行内公式扫描时避开这些区间
  const occupied: BlockRange[] = [];
  scanBlockMath(state, occupied);
  scanMermaid(state, occupied);
  scanTables(state, occupied);
  const ranges: BlockRange[] = [...occupied];
  scanInlineMath(state, ranges, occupied);

  const cursor = state.selection.main.head;
  const deco: Range<Decoration>[] = [];
  const atomic: Range<Decoration>[] = [];
  const hideLines: number[] = [];
  const sorted = ranges.sort((a, b) => a.from - b.from);
  for (const r of sorted) {
    // 光标落在整块范围（默认自身区间）内：露源码可编辑
    const region = r.region ?? r;
    if (cursor >= region.from && cursor <= region.to) continue;
    if (r.from >= r.to) continue;
    if (r.kind === "hide") {
      // 空 replace：隐藏围栏/内容行，源码保留可编辑；
      // 行装饰把残留行高压到 0——否则每个被隐藏行仍占 ~26px，多行块级
      // 公式下方会出现大段虚空（真机实证：麦克斯韦 8 行块 ≈180px 空隙）
      deco.push(Decoration.replace({}).range(r.from, r.to));
      hideLines.push(state.doc.lineAt(r.from).number);
      continue;
    }
    if (r.kind === "insert") {
      if (!r.widget) continue;
      // 插入式 block widget：独立成块，高度由 CM6 正常测量
      deco.push(Decoration.widget({ widget: r.widget, block: true }).range(r.from));
      continue;
    }
    if (!r.widget) continue;
    const range = Decoration.replace({ widget: r.widget, block: r.block }).range(
      r.from,
      r.to,
    );
    deco.push(range);
    atomic.push(range);
  }
  // 折叠被隐藏行（行装饰，line class 压行高；与 replace 同排序侧合并）
  for (const ln of hideLines) {
    const line = state.doc.line(ln);
    deco.push(
      Decoration.line({ class: "cm-lpb-hidden-line" }).range(line.from),
    );
  }
  return {
    decorations: Decoration.set(deco, true),
    atomicRanges: RangeSet.of<Decoration>(atomic, true),
  };
}

/* ============ ViewPlugin 接入 ============ */

class BlockPreviewPlugin {
  decorations: DecorationSet;
  private notifyPending = false;

  constructor(private view: EditorView) {
    this.decorations = buildBlockDecorations(view.state).decorations;
    // 异步渲染完成：直接重算本插件装饰（新 widget 携带 rendered，eq 不等者重建
    // DOM，eq 相等者复用），高度变化经 ResizeObserver→requestMeasure 进入
    // CM6 正常测量流程。不用 dispatch 空事务：那会让 update 对任意事务重算，
    // 与 eq/ResizeObserver 形成重建风暴（真机实测视口空白）。
    notifyRendered = () => {
      // 异步调度：widget.toDOM 在 CM6 更新流程内执行，同步 dispatch 会命中
      // 「更新中再入」保护抛异常（真机实测：渲染中断、视口之后全白）
      if (this.notifyPending) return;
      this.notifyPending = true;
      setTimeout(() => {
        this.notifyPending = false;
        if (!this.view) return;
        this.decorations = buildBlockDecorations(this.view.state).decorations;
        // 空事务触发重绘（facet 重读 decorations）；update 条件不含
        // transactions，不会递归重算
        this.view.dispatch({});
        // KaTeX/mermaid 异步渲染后高度从占位变成实际值，必须让 CM6 重测
        // 行高与视口，否则 widget 所在行仍按默认行高(18px)计算 → 公式重叠
        this.view.requestMeasure();
      }, 0);
    };
  }

  update(update: ViewUpdate): void {
    if (update.docChanged || update.selectionSet || update.viewportChanged) {
      this.decorations = buildBlockDecorations(update.state).decorations;
    }
  }

  destroy(): void {
    notifyRendered = null;
  }
}

/** 供 EditorState.extensions 使用的块级富渲染扩展（与 livePreview 一起挂载） */
export const livePreviewBlocks = ViewPlugin.fromClass(BlockPreviewPlugin, {
  decorations: (plugin) => plugin.decorations,
});

/** 方向键整块跳过 widget 区间 */
export const livePreviewBlocksAtomic = EditorView.atomicRanges.of((view) =>
  buildBlockDecorations(view.state).atomicRanges,
);

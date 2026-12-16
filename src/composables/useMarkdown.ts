/**
 * markdown 渲染组合式函数(主线程侧)。
 *
 * 架构:
 * - renderMarkdown:异步,优先在 Web Worker 中执行 markdown-it + hljs(纯字符串),
 *   主线程只做 DOMPurify 净化;结果按源内容哈希缓存,命中时零开销。
 * - renderMermaid:带 SVG 结果缓存 + 全局串行渲染队列 + 可视区域懒渲染
 *   (IntersectionObserver),避免打开文档即全量渲染造成首屏卡顿。
 * - renderMath:保持同步/近同步语义,供各处调用。
 * - extractHeadings:异步,Worker 优先执行(主线程不再持有 markdown-it 实例),
 *   避免启动期在主线程同步 tokenize 大文档。
 * - extractHeadingsWithRender:一次完整渲染同时产出 headings 与 html 并缓存两者,
 *   供「打开/激活文档」路径使用——消除「先仅提取大纲、再渲染 HTML」的重复解析,
 *   并让随后的 MarkdownView 渲染直接命中 HTML 缓存。
 * - renderMarkdownFull:完整渲染(html + headings),统一缓存入口。
 */
import DOMPurify from "dompurify";
import type { Heading } from "./markdownEngine";
import {
  markdownHtmlCache,
  markdownHeadingsCache,
  mermaidSvgCache,
  markdownCacheKey,
  mermaidCacheKey,
} from "./renderCache";
import { renderMarkdownOffThread, extractHeadingsOffThread } from "./markdownWorkerClient";

export type { Heading };

/**
 * 完整渲染 markdown → { 净化后 HTML, 标题大纲 }。
 * markdown-it + hljs 在 Worker 线程执行,主线程仅做 DOMPurify 净化;html 与 headings
 * 一并按源哈希缓存,使同源的大纲提取与视图渲染只解析一次。
 *
 * 缓存命中要求 html 与 headings 同时存在——本函数是唯一同时写入两者的路径
 * (extractHeadings 仅写 headings),故二者要么同批写入、要么同批缺失,不会出现
 * 「html 在、headings 不在」的错配;若未来新增只写单侧的路径,需同步此判据。
 */
async function renderMarkdownFull(
  source: string
): Promise<{ html: string; headings: Heading[] }> {
  const { key, length } = markdownCacheKey(source);
  const cachedHtml = markdownHtmlCache.get(key, length);
  const cachedHeadings = markdownHeadingsCache.get(key, length);
  if (cachedHtml !== undefined && cachedHeadings !== undefined) {
    return { html: cachedHtml, headings: cachedHeadings };
  }
  const { html: raw, headings } = await renderMarkdownOffThread(source);
  const html = sanitizeHtml(raw);
  markdownHtmlCache.set(key, html, length);
  markdownHeadingsCache.set(key, headings, length);
  return { html, headings };
}

/**
 * 异步渲染 markdown → 净化后 HTML。
 * markdown-it + hljs 在 Worker 线程执行,主线程仅做 DOMPurify 净化;结果按源哈希缓存。
 */
export async function renderMarkdown(source: string): Promise<string> {
  return (await renderMarkdownFull(source)).html;
}

function sanitizeHtml(raw: string): string {
  return DOMPurify.sanitize(raw, {
    // title 供 CriticMarkup 评论气泡悬停显示
    ADD_ATTR: [
      "target",
      "data-math",
      "data-source-line",
      "width",
      "height",
      "title",
    ],
  });
}

let headingsErrorLogged = false;

function reportHeadingsFailure(e: unknown): void {
  if (!headingsErrorLogged) {
    headingsErrorLogged = true;
    console.warn("extract headings failed:", e);
  }
}

/** 仅提取标题大纲(异步,Worker headings-only 路径)。
 *  无 HTML 净化开销,用于编辑中的实时大纲刷新;命中缓存时零开销。
 *  失败返回空大纲并仅首次记录警告:大纲非关键路径(仅目录/章节标记),
 *  不应因一次提取失败而阻断文件打开/会话恢复。 */
export async function extractHeadings(source: string): Promise<Heading[]> {
  const { key, length } = markdownCacheKey(source);
  const cached = markdownHeadingsCache.get(key, length);
  if (cached !== undefined) return cached;
  try {
    const headings = await extractHeadingsOffThread(source);
    markdownHeadingsCache.set(key, headings, length);
    return headings;
  } catch (e) {
    reportHeadingsFailure(e);
    return [];
  }
}

/** 提取标题大纲,同时完整渲染并缓存 HTML(供「打开/激活文档」路径使用)。
 *  一次渲染同时得到 headings 与 html:既避免与 MarkdownView 的渲染重复解析,
 *  又让随后的视图渲染直接命中 HTML 缓存。失败回退空大纲(同 extractHeadings)。 */
export async function extractHeadingsWithRender(source: string): Promise<Heading[]> {
  try {
    return (await renderMarkdownFull(source)).headings;
  } catch (e) {
    reportHeadingsFailure(e);
    return [];
  }
}

/**
 * MathJax SVG 渲染单例（屏幕显示路径）。
 * WebKitGTK 的 inline-table baseline 计算缺陷会让 KaTeX 的 HTML 输出在
 * aligned/矩阵/上下标上重叠错乱（引擎级 bug，CSS 无法绕过）；MathJax 的
 * SVG 输出由 JS 完全控制排版，不依赖浏览器 inline-table/字体度量，跨引擎一致。
 * 离线导出路径（renderMath）仍用 KaTeX，输出的 HTML 不经 WebKitGTK 显示。
 */
type MjDoc = { convert(tex: string, opts: { display: boolean }): any };
let mjDoc: MjDoc | null = null;
let mjAdaptor: any = null;
async function getMathJaxDoc(): Promise<{ doc: MjDoc; adaptor: any }> {
  if (mjDoc && mjAdaptor) return { doc: mjDoc, adaptor: mjAdaptor };
  const [{ mathjax }, { TeX }, { SVG }, { liteAdaptor }, { RegisterHTMLHandler }, { AllPackages }] =
    await Promise.all([
      import("mathjax-full/js/mathjax.js"),
      import("mathjax-full/js/input/tex.js"),
      import("mathjax-full/js/output/svg.js"),
      import("mathjax-full/js/adaptors/liteAdaptor.js"),
      import("mathjax-full/js/handlers/html.js"),
      import("mathjax-full/js/input/tex/AllPackages.js"),
    ]);
  const adaptor = liteAdaptor();
  RegisterHTMLHandler(adaptor);
  const tex = new TeX({ packages: AllPackages });
  // fontCache:'none' 让每个 SVG 字形自包含，避免跨节点 <use> defs 引用
  const svg = new SVG({ fontCache: "none" });
  mjDoc = mathjax.document("", { InputJax: tex, OutputJax: svg }) as MjDoc;
  mjAdaptor = adaptor;
  return { doc: mjDoc, adaptor };
}

let katexLoading: Promise<any> | null = null;
async function loadKatex() {
  if (!katexLoading) {
    katexLoading = (async () => {
      // CSS 已在 main.ts 静态导入（动态注入在 Tauri 下时序错乱导致公式重叠）
      const mod = await import("katex");
      return (mod as any).default ?? mod;
    })();
  }
  return katexLoading;
}

let mermaidLoading: Promise<any> | null = null;
async function loadMermaid() {
  if (!mermaidLoading) {
    mermaidLoading = (async () => {
      const mod = await import("mermaid");
      return (mod as any).default ?? mod;
    })();
  }
  return mermaidLoading;
}

function getCurrentTheme(): string {
  return document.documentElement.dataset.theme === "dark" ? "dark" : "light";
}

function configureMermaid(mermaid: any): void {
  mermaid.initialize({
    startOnLoad: false,
    theme: getCurrentTheme(),
    securityLevel: "strict",
    htmlLabels: false,
    flowchart: { htmlLabels: false },
    class: { htmlLabels: false },
  });
}

export async function renderMath(container: HTMLElement): Promise<void> {
  const inline = container.querySelectorAll<HTMLElement>(".math-inline");
  const block = container.querySelectorAll<HTMLElement>(".math-block");
  if (inline.length === 0 && block.length === 0) return;
  const katex = await loadKatex();
  inline.forEach((el) => {
    const expr = el.dataset.math ?? "";
    try {
      katex.render(expr, el, { throwOnError: false, displayMode: false });
    } catch {
      el.textContent = expr;
    }
  });
  block.forEach((el) => {
    const expr = el.dataset.math ?? "";
    try {
      katex.render(expr, el, { throwOnError: false, displayMode: true });
    } catch {
      el.textContent = expr;
    }
  });
}

/** MathJax SVG 字符串渲染（供 livePreview widget 持有渲染结果）；失败回退转义源码。
 *  用 SVG 而非 KaTeX HTML:绕开 WebKitGTK inline-table baseline 缺陷，公式不重叠。 */
export async function renderMathToString(
  expr: string,
  display: boolean
): Promise<string> {
  try {
    const { doc, adaptor } = await getMathJaxDoc();
    const node = doc.convert(expr, { display });
    return adaptor.outerHTML(node) as string;
  } catch {
    return escapeText(expr);
  }
}

/** mermaid 字符串渲染（串行队列 + sanitize + SVG 缓存）；失败回退错误 pre */
export async function renderMermaidToString(code: string): Promise<string> {
  const theme = getCurrentTheme();
  const { key, length } = mermaidCacheKey(theme, code);
  const cachedSvg = mermaidSvgCache.get(key, length);
  if (cachedSvg !== undefined) return cachedSvg;
  return enqueueRender(async () => {
    const mermaid = await loadMermaid();
    configureMermaid(mermaid);
    const id = `mermaid-${Date.now()}-${mermaidIdCounter++}`;
    try {
      const { svg } = await mermaid.render(id, code);
      const cleaned = sanitizeMermaidSvg(svg);
      mermaidSvgCache.set(key, cleaned, length);
      return cleaned;
    } catch (e: any) {
      return `<pre class="mermaid-error">Mermaid: ${escapeText(String(e?.message ?? e))}</pre>`;
    }
  });
}

/** 纯文本转义（渲染失败回退用，避免源码中的 <>& 破坏 HTML） */
function escapeText(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
}

function sanitizeMermaidSvg(svg: string): string {
  // 字符串级清洗,避免 DOMParser XML 解析导致 <foreignObject> 内 HTML 标签(<p>/<br>)报 tag mismatch
  //
  // ⚠️ 边界说明(已知限制,勿在未评估前放宽):
  // - 这是字符串正则清洗而非 DOM 遍历,对 <style>/<text> 内容中恰好出现
  //   `onclick=`、`<script` 等字面文本的边界场景可能误删(当前 htmlLabels:false
  //   下 mermaid 不输出 foreignObject/内联脚本,风险未触发);
  // - 若未来开启 htmlLabels:true 或引入含内联样式的图表,应回归验证此处;
  // - 替代方案:改用 DOMParser(HTML 模式)解析后按节点遍历清洗,但需处理
  //   foreignObject 内 HTML 标签与 XML 序列化的兼容性。
  //
  // 1. 移除 <script> 标签及其内容
  let cleaned = svg.replace(/<script[^>]*>[\s\S]*?<\/script>/gi, "");
  // 2. 移除 event handler 属性(onclick/onerror 等)
  cleaned = cleaned.replace(/\s+on\w+="[^"]*"/gi, "");
  cleaned = cleaned.replace(/\s+on\w+='[^']*'/gi, "");
  cleaned = cleaned.replace(/\s+on\w+=\w+/gi, "");
  // 3. 移除 javascript: 的 href/xlink:href
  cleaned = cleaned.replace(/\s+href="javascript:[^"]*"/gi, "");
  cleaned = cleaned.replace(/\s+xlink:href="javascript:[^"]*"/gi, "");
  // 4. SVG 内部 <style> 内联化
  cleaned = inlineMermaidSvgStyles(cleaned);
  return cleaned;
}

/**
 * 把 SVG 内部 <style> 的规则展开为各元素的 style 属性，然后删除 <style>。
 *
 * 真机实证：WebKitGTK 对 innerHTML 注入的 SVG，其内部 <style> 的规则不
 * 作用到节点（styleLen=5798 在、节点 computed fill=rgb(0,0,0) 黑块）；
 * Chrome 正常。style 属性是所有引擎的公共路径，展开后跨引擎一致。
 *
 * 解析用 HTML DOMParser（非 XML）：mermaid 输出为 HTML 内联 SVG，
 * foreignObject 内可能含 HTML 标签，XML 模式会 tag-mismatch 报错。
 * 仅处理 mermaid 自身输出的安全子集（mermaidIdCounter 生成的独一 id
 * + class/hex 颜色声明），选择器不支持的后代组合按 4 位深度近似展开。
 */
function inlineMermaidSvgStyles(svg: string): string {
  try {
    // 提取 <style> 内容
    const m = svg.match(/<style[^>]*>([\s\S]*?)<\/style>/i);
    if (!m) return svg;
    const cssText = m[1];

    // 简易 CSS 解析：selector { decls }（mermaid 输出无嵌套 @media 等）
    const rules: Array<{ sel: string; decls: string }> = [];
    const re = /([^{}]+)\{([^{}]*)\}/g;
    let rm: RegExpExecArray | null;
    while ((rm = re.exec(cssText)) !== null) {
      const sel = rm[1].trim();
      const decls = rm[2].trim();
      if (!sel || !decls) continue;
      if (sel.startsWith("@")) continue; // @keyframes 等原样保留不了，跳过（mermaid 动画非必需）
      rules.push({ sel, decls });
    }
    if (rules.length === 0) return svg;

    // DOM 解析
    const parsed = new DOMParser().parseFromString(svg, "text/html");
    const root = parsed.querySelector("svg");
    if (!root) return svg;

    let applied = 0;
    for (const { sel, decls } of rules) {
      // mermaid 选择器形如 "#svgId .a .b" / "#svgId .node rect" / "#svgId"
      //（只匹配 svg 根：font-family/size 声明）。剥 id 前缀后查询；
      // rest 为空表示规则只针对根元素，直接落 attribute 到根。
      const parts = sel.split(/\s+/).filter(Boolean);
      const rest = parts.filter((p) => !p.startsWith("#")).join(" ");
      if (!rest) {
        for (const decl of decls.split(";")) {
          const idx = decl.indexOf(":");
          if (idx <= 0) continue;
          const prop = decl.slice(0, idx).trim().toLowerCase();
          const value = decl.slice(idx + 1).trim().toLowerCase();
          // svg 根的 font-family/size 决定全局文字度量：缺失会让文字用
          // 继承的 monospace（更宽）→ 布局算好的框装不下文字 → 溢出错位
          //（真机实证：连线标签压线、时序图参与者文字出框）。
          // family 归一为 sans-serif：mermaid 布局与最终渲染用同一度量，
          // 避免指定字体在真机缺失时回退出不同宽度
          if (prop === "font-size" || prop === "font-family") {
            root.setAttribute(
              prop,
              prop === "font-family" ? "sans-serif" : value,
            );
            applied += 1;
          }
        }
        continue;
      }
      let els: Element[];
      try {
        els = Array.from(root.querySelectorAll(rest));
      } catch {
        continue; // 非法选择器跳过，不阻断其余规则
      }
      for (const el of els) {
        // hex 统一小写（无渲染差异，规避潜在的大小写解析差异）
        for (const decl of decls.split(";")) {
          const idx = decl.indexOf(":");
          if (idx <= 0) continue;
          const prop = decl.slice(0, idx).trim().toLowerCase();
          let value = decl.slice(idx + 1).trim().toLowerCase();
          if (!prop || !value) continue;
          if (prop === "fill" || prop === "stroke") {
            if (value === "none" || value.startsWith("url(") || value.startsWith("var(")) continue;
            // 非法值兜底：无法识别的颜色一律跳过，绝不写 black
            if (!/^(#[0-9a-f]{3,8}|rgb|hsl|[a-z]+)$/.test(value.replace(/\s+/g, ""))) continue;
            // 写 presentation attribute（引擎最底层路径，优先级低于 style），
            // 而非 style 属性——真机实证 WebKitGTK 对 innerHTML 注入 SVG 的
            // style 属性 fill 不生效（computed 黑），attribute 是最后可靠通道
            el.setAttribute(prop, value);
          } else if (SVG_ATTR_PROPS.has(prop)) {
            // 白名单内的其余 SVG presentation attribute（线宽/虚线/透明度/
            // 文字排版）：文字类声明缺失会导致标签错位（真机实证）
            el.setAttribute(prop, value);
          }
        }
        applied += 1;
      }
    }
    if (applied === 0) return svg;

    // 删除 <style> 后，把 mermaid 原生 style 属性（stroke-width/dasharray 等）
    // 的可映射项搬到 presentation attribute：style 属性在真机不可靠（同上）
    for (const el of Array.from(root.querySelectorAll("[style]"))) {
      const raw = el.getAttribute("style") ?? "";
      for (const decl of raw.split(";")) {
        const idx = decl.indexOf(":");
        if (idx <= 0) continue;
        const prop = decl.slice(0, idx).trim().toLowerCase();
        const value = decl.slice(idx + 1).trim().toLowerCase();
        if (!prop || !value) continue;
        if (
          prop === "stroke-width" ||
          prop === "stroke-dasharray" ||
          prop === "fill" ||
          prop === "stroke" ||
          prop === "opacity"
        ) {
          // attribute 优先级低于 style；同名以 style 为准的行为在本引擎已不可
          // 依赖，直接双写一致值（这里值即最终值，无双向覆盖问题）
          el.setAttribute(prop, value);
        }
      }
      el.removeAttribute("style");
    }

    // 删除 <style> 后序列化
    const styleEl = root.querySelector("style");
    styleEl?.remove();
    const out = root.outerHTML;
    // outerHTML 对自闭合与命名空间基本无损；校验仍含 svg 根
    return out.includes("<svg") ? out : svg;
  } catch {
    return svg; // 任何解析异常回退原文（保底可显示，即便黑块）
  }
}

/** 可安全落为 SVG presentation attribute 的白名单（含文字排版） */
const SVG_ATTR_PROPS = new Set([
  "stroke-width",
  "stroke-dasharray",
  "stroke-linecap",
  "stroke-linejoin",
  "opacity",
  "fill-opacity",
  "stroke-opacity",
  "font-size",
  "font-family",
  "font-weight",
  "text-anchor",
  "dominant-baseline",
  "letter-spacing",
]);

let mermaidIdCounter = 0;

/** mermaid 全局串行渲染队列:initialize() 与 render() 必须串行,避免并发污染主题 */
type RenderTask = () => Promise<unknown>;
const renderQueue: RenderTask[] = [];
let isRendering = false;

function enqueueRender<T>(task: () => Promise<T>): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    renderQueue.push(async () => {
      try {
        resolve(await task());
      } catch (e) {
        reject(e);
      }
    });
    pumpQueue();
  });
}

async function pumpQueue(): Promise<void> {
  if (isRendering) return;
  isRendering = true;
  try {
    while (renderQueue.length > 0) {
      const task = renderQueue.shift()!;
      await task();
    }
  } finally {
    isRendering = false;
  }
}

/** 懒渲染调度器:维护每个容器上的 IntersectionObserver */
const containerObservers = new WeakMap<HTMLElement, IntersectionObserver>();
const containerPending = new WeakMap<HTMLElement, Set<HTMLElement>>();

function scheduleLazyRender(
  container: HTMLElement,
  blocks: HTMLElement[],
  renderBlock: (el: HTMLElement) => Promise<void>
): void {
  const pendingSet = containerPending.get(container) ?? new Set<HTMLElement>();
  for (const el of blocks) pendingSet.add(el);
  containerPending.set(container, pendingSet);

  let observer = containerObservers.get(container);
  if (!observer) {
    observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (!entry.isIntersecting) continue;
          const el = entry.target as HTMLElement;
          const set = containerPending.get(container);
          if (!set || !set.delete(el)) continue;
          observer!.unobserve(el);
          void renderBlock(el).catch(() => {
            /* 单块失败不影响其余块;错误态已写入块内 */
          });
        }
      },
      { root: container.closest("[data-scroll-root]") ?? null, rootMargin: "200px 0px" }
    );
    containerObservers.set(container, observer);
  }

  for (const el of pendingSet) observer.observe(el);
}

/**
 * 清理容器上的懒渲染观察器:组件卸载时调用,disconnect 观察器并释放 pending 引用,
 * 避免容器销毁后 IntersectionObserver 与 DOM 块残留造成资源堆积。
 */
export function disposeMermaidObserver(container: HTMLElement): void {
  const observer = containerObservers.get(container);
  if (observer) {
    observer.disconnect();
    containerObservers.delete(container);
  }
  containerPending.delete(container);
}

/**
 * 渲染容器内所有 mermaid 块。
 * - force=false:仅渲染尚未渲染且位于可视区域的块(懒渲染);
 * - force=true:全量渲染(主题切换/导出前),跳过已渲染且主题未变、缓存命中的块。
 * SVG 结果按 主题+代码 哈希缓存,二次渲染零成本。
 */
export async function renderMermaid(
  container: HTMLElement,
  force = false
): Promise<void> {
  let blocks = Array.from(
    container.querySelectorAll<HTMLElement>(".mermaid-block")
  );
  const theme = getCurrentTheme();

  const doRender = async (el: HTMLElement): Promise<void> => {
    let code: string;
    if (el.dataset.mermaidSrc != null) {
      code = el.dataset.mermaidSrc;
    } else {
      code = el.textContent ?? "";
      el.dataset.mermaidSrc = code;
    }
    const { key, length } = mermaidCacheKey(theme, code);
    const cachedSvg = mermaidSvgCache.get(key, length);
    if (cachedSvg !== undefined) {
      el.innerHTML = cachedSvg;
      el.classList.add("mermaid-rendered");
      el.dataset.mermaidTheme = theme;
      return;
    }

    await enqueueRender(async () => {
      if (el.classList.contains("mermaid-rendered")) return;
      const mermaid = await loadMermaid();
      configureMermaid(mermaid);
      const id = `mermaid-${Date.now()}-${mermaidIdCounter++}`;
      try {
        const { svg } = await mermaid.render(id, code);
        const cleaned = sanitizeMermaidSvg(svg);
        mermaidSvgCache.set(key, cleaned, length);
        el.innerHTML = cleaned;
        el.classList.add("mermaid-rendered");
        el.dataset.mermaidTheme = theme;
      } catch (e: any) {
        const pre = document.createElement("pre");
        pre.className = "mermaid-error";
        pre.textContent = `Mermaid: ${String(e?.message ?? e)}`;
        el.replaceChildren(pre);
        el.classList.add("mermaid-rendered");
      }
    });
  };

  if (force) {
    for (const el of blocks) {
      if (el.dataset.mermaidTheme === theme) continue;
      await doRender(el);
    }
    return;
  }

  // 懒渲染:已渲染的跳过,其余交给 IntersectionObserver 按可视区域触发
  blocks = blocks.filter(
    (el) => !el.classList.contains("mermaid-rendered")
  );
  if (blocks.length === 0) return;
  scheduleLazyRender(container, blocks, doRender);
}

/** 立即渲染容器内所有未渲染的 mermaid 块(导出、打印、查找前调用,保证内容完整) */
export async function renderMermaidAll(container: HTMLElement): Promise<void> {
  await renderMermaid(container, true);
}

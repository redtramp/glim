/**
 * livePreviewBlocks 测试：块级富渲染（公式/表格/mermaid）的区间识别与 widget 结构。
 * renderMermaid 被 mock（jsdom 下 mermaid 过重）；renderMath 走真实 KaTeX（jsdom 可渲染）。
 */
import { describe, it, expect } from "vitest";
import { EditorState } from "@codemirror/state";
import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import {
  buildBlockDecorations,
  MathWidget,
  TableWidget,
  MermaidWidget,
} from "./livePreviewBlocks";

function stateOf(doc: string, cursor = 0): EditorState {
  return EditorState.create({
    doc,
    selection: { anchor: cursor },
    extensions: [markdown({ base: markdownLanguage })],
  });
}

/** 收集 replace-widget 区间：[from, to, widgetConstructorName, block?] */
function widgetsOf(state: EditorState) {
  const out: { from: number; to: number; kind: string; block: boolean }[] = [];
  const { decorations } = buildBlockDecorations(state);
  const iter = decorations.iter();
  while (iter.value) {
    const spec = iter.value.spec as { widget?: unknown; block?: boolean };
    if (spec.widget) {
      out.push({
        from: iter.from,
        to: iter.to,
        kind: (spec.widget as object).constructor.name,
        block: Boolean(spec.block),
      });
    }
    iter.next();
  }
  return out;
}

describe("livePreviewBlocks / 行内公式", () => {
  it("$...$ 产出行内 MathWidget", () => {
    const s = stateOf("质能方程 $E = mc^2$ 结束\n");
    const ws = widgetsOf(s);
    expect(ws).toHaveLength(1);
    expect(ws[0].kind).toBe("MathWidget");
    expect(ws[0].block).toBe(false);
    expect(s.doc.sliceString(ws[0].from, ws[0].to)).toBe("$E = mc^2$");
  });

  it("同一行多个行内公式各自产出", () => {
    const s = stateOf("a $x$ b $y$ c\n");
    expect(widgetsOf(s)).toHaveLength(2);
  });

  it("光标在公式内 → 露源码不产出", () => {
    const doc = "a $x+1$ b\n";
    const s = stateOf(doc, doc.indexOf("x"));
    expect(widgetsOf(s)).toHaveLength(0);
  });

  it("空内容 $ $ 与转义 \\$ 不产出", () => {
    const s = stateOf("price $ $ and \\$5$ x\n");
    // \$5$ 中 \$ 被转义不应开启公式；$ $ 空内容不产出
    expect(widgetsOf(s)).toHaveLength(0);
  });

  it("货币 $1.20 与 $5.99 不配成公式（闭定界符前空白规则）", () => {
    const s = stateOf("| Apple | 1.00 | $1.20 |\n| Banana | 12 | $0.50 |\n");
    expect(widgetsOf(s)).toHaveLength(0);
  });
});

describe("livePreviewBlocks / 块级公式", () => {
  it("$$ 围栏产出单行 MathWidget（block:false）+ 原文 hide", () => {
    // CM6 6.43 缺陷规避：跨行 block replace 承载高 KaTeX widget 会让
    // heightMap 膨胀、视口冻结。改为首内容行单行 block:false widget
    // （display:block 按块布局防多行公式重叠）+ 其余行空 replace 隐藏。
    const doc = "$$\nE = mc^2\n$$\nafter\n";
    const s = stateOf(doc, doc.length);
    const ws = widgetsOf(s);
    expect(ws).toHaveLength(1);
    expect(ws[0].block).toBe(false);
    expect(ws[0].kind).toBe("MathWidget");
    const w = widgetInstance(s, 0) as MathWidget;
    expect(w.expr).toBe("E = mc^2");
    expect(w.display).toBe(true);
  });

  it("块级公式原文行被 hide（空 replace）", () => {
    const doc = "$$\nE = mc^2\n$$\nafter\n";
    const s = stateOf(doc, doc.length);
    const { decorations } = buildBlockDecorations(s);
    let hideCount = 0;
    const iter = decorations.iter();
    while (iter.value) {
      const spec = iter.value.spec as { widget?: unknown };
      if (!spec.widget && iter.from !== iter.to) hideCount += 1;
      iter.next();
    }
    // 起始/结束围栏 2 行 hide（公式内容行挂 widget 不 hide）
    expect(hideCount).toBe(2);
  });

  it("未闭合 $$ 不产出（保留源码）", () => {
    const s = stateOf("$$\nE = mc^2\nafter\n");
    expect(widgetsOf(s)).toHaveLength(0);
  });

  it("光标在块内 → 露源码", () => {
    const doc = "$$\nx\n$$\n";
    const s = stateOf(doc, doc.indexOf("x"));
    expect(widgetsOf(s)).toHaveLength(0);
  });
});

describe("livePreviewBlocks / mermaid", () => {
  it("```mermaid 围栏产出 block MermaidWidget，代码不含围栏", () => {
    const doc = "```mermaid\ngraph TD\nA-->B\n```\nafter\n";
    const s = stateOf(doc, doc.length);
    const ws = widgetsOf(s);
    expect(ws).toHaveLength(1);
    expect(ws[0].kind).toBe("MermaidWidget");
    expect(ws[0].block).toBe(false);
    const w = widgetInstance(s, 0) as MermaidWidget;
    expect(w.code).toContain("graph TD");
    expect(w.code).not.toContain("```");
  });

  it("非 mermaid 围栏不产出", () => {
    const s = stateOf("```js\nconst a = 1;\n```\n");
    expect(widgetsOf(s)).toHaveLength(0);
  });

  it("光标在围栏内 → 露源码", () => {
    const doc = "```mermaid\ngraph TD\n```\n";
    const s = stateOf(doc, doc.indexOf("graph"));
    expect(widgetsOf(s)).toHaveLength(0);
  });
});

describe("livePreviewBlocks / 表格", () => {
  it("GFM 表格产出 block TableWidget", () => {
    const doc = "| a | b |\n|---|---:|\n| 1 | 2 |\nafter\n";
    const s = stateOf(doc, doc.length);
    const ws = widgetsOf(s);
    expect(ws).toHaveLength(1);
    expect(ws[0].kind).toBe("TableWidget");
    expect(ws[0].block).toBe(false);
  });

  it("无分隔行的管道文本不产出", () => {
    const s = stateOf("| a | b |\nplain line\n");
    expect(widgetsOf(s)).toHaveLength(0);
  });

  it("光标在表格内 → 露源码", () => {
    const doc = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    const s = stateOf(doc, doc.indexOf("1"));
    expect(widgetsOf(s)).toHaveLength(0);
  });
});

describe("livePreviewBlocks / widget DOM", () => {
  it("MathWidget 占位为源码，缓存命中时直接渲染 KaTeX", async () => {
    // 未渲染：占位源码
    const w0 = new MathWidget("E = mc^2", false, "");
    const d0 = w0.toDOM();
    expect(d0.textContent).toContain("$E = mc^2$");
    // 已渲染（模拟缓存命中）：直接输出 KaTeX HTML
    const w1 = new MathWidget("x^2", false, '<span class="katex">x2</span>');
    const d1 = w1.toDOM();
    expect(d1.querySelector(".katex")).not.toBeNull();
  });

  it("MathWidget eq 按值比较（rendered 变化才重建 DOM）", () => {
    const a = new MathWidget("x", false, "");
    expect(a.eq(new MathWidget("x", false, ""))).toBe(true);
    expect(a.eq(new MathWidget("x", false, "<i>r</i>"))).toBe(false);
    expect(a.eq(new MathWidget("y", true, ""))).toBe(false);
  });

  it("TableWidget 占位为源码，缓存命中时直接渲染 table", () => {
    const w0 = new TableWidget("| x |", "");
    expect(w0.toDOM().textContent).toBe("| x |");
    const w1 = new TableWidget("| x |", "<table><tr><td>x</td></tr></table>");
    expect(w1.toDOM().querySelector("table")).not.toBeNull();
  });

  it("TableWidget 只设最小高度，不在表格容器内制造固定高度与纵向滚动", () => {
    const dom = new TableWidget("| a | b |\n| --- | --- |\n| 1 | 2 |", "<table></table>").toDOM();
    expect(dom.style.minHeight).toBeTruthy();
    expect(dom.style.height).toBe("");
    expect(dom.style.overflow).toBe("");
  });

  it("MermaidWidget 占位为源码，缓存命中时直接输出 SVG", () => {
    const w0 = new MermaidWidget("graph TD\nA-->B", "");
    expect(w0.toDOM().textContent).toContain("graph TD");
    const w1 = new MermaidWidget("graph TD", "<svg></svg>");
    expect(w1.toDOM().querySelector("svg")).not.toBeNull();
  });
});

/** 取第 i 个 widget 装饰的实例 */
function widgetInstance(state: EditorState, i: number): unknown {
  const { decorations } = buildBlockDecorations(state);
  const iter = decorations.iter();
  let idx = 0;
  while (iter.value) {
    const spec = iter.value.spec as { widget?: unknown };
    if (spec.widget) {
      if (idx === i) return spec.widget;
      idx += 1;
    }
    iter.next();
  }
  return null;
}

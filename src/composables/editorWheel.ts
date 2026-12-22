/**
 * 编辑器滚轮回退（WebKitGTK/Wayland）：
 * 部分环境下原生 wheel 无法驱动嵌套滚动容器（tauri-apps/tauri#14427），
 * 但脚本写 scrollTop 仍然有效（方向键滚动、scrollToLine 走的就是这条路径）。
 * 这里只做判定和换算，DOM 事件绑定留给组件：
 * - 把“上一个 wheel 之后滚动位置没变、且当时不在可滚边界”视为原生未生效；
 * - 连续命中 threshold 次后永久接管，把 deltaX/deltaY 换算成 scrollTop/scrollLeft；
 * - 原生正常的平台完全不干预（不改位置、不 preventDefault）；
 * - 首个 wheel 只能建立基准，因此接管至少发生在第 threshold + 1 个事件。
 */

/** 判定原生滚动失效所需的连续未滚动次数（避开位置滞后一帧的误判） */
export const WHEEL_TAKEOVER_THRESHOLD = 2;

export interface WheelLike {
  deltaX: number;
  deltaY: number;
  deltaMode: number;
}

/** 每个 delta 单位对应的像素数（DOM_DELTA_LINE / DOM_DELTA_PAGE） */
export function wheelUnit(e: WheelLike, scroller: HTMLElement): number {
  if (e.deltaMode === 1) return 16;
  if (e.deltaMode === 2) return scroller.clientHeight || 1;
  return 1;
}

/** 该方向是否已经到边界（此时原生无可滚动量，不能算作失效） */
export function wheelAtBoundary(e: WheelLike, scroller: HTMLElement): boolean {
  const maxTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
  if (e.deltaY < 0 && scroller.scrollTop <= 0) return true;
  if (e.deltaY > 0 && scroller.scrollTop >= maxTop) return true;
  return false;
}

/** 按 wheel delta 滚动容器；真正发生了位移才返回 true */
export function scrollByWheel(e: WheelLike, scroller: HTMLElement): boolean {
  const unit = wheelUnit(e, scroller);
  const maxTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
  const maxLeft = Math.max(0, scroller.scrollWidth - scroller.clientWidth);
  const top = Math.min(Math.max(0, scroller.scrollTop + e.deltaY * unit), maxTop);
  const left = Math.min(Math.max(0, scroller.scrollLeft + e.deltaX * unit), maxLeft);
  if (top === scroller.scrollTop && left === scroller.scrollLeft) return false;
  scroller.scrollTop = top;
  scroller.scrollLeft = left;
  return true;
}

/** 表格横向滚动容器选择器（编辑器块 widget 与预览/导出包裹层一致） */
export const TABLE_SCROLL_SELECTOR = ".cm-lpb-table, .table-wrap";

export interface TableWheelScroll {
  /** 表格是否消费了横向滚动 */
  horizontal: boolean;
  /** 文档是否仍可纵向滚动 */
  vertical: boolean;
}

/**
 * 解析落在表格上的滚轮：WebKitGTK/Wayland 下宿主接管了全部 wheel,
 * 表格自身的横向滚动条无法被滚轮驱动,这里把增量换算到表格容器。
 * - 普通纵向滚轮：表格有横向溢出且未到边界时横向滚动,到边界后交还文档;
 * - Shift+滚轮：仅横向滚动表格；
 * - 触控板斜向滚动：表格横向 + 文档纵向同时进行。
 */
export function resolveTableWheel(
  e: WheelLike & { shiftKey?: boolean; target?: unknown },
  host: HTMLElement | null
): TableWheelScroll {
  const none: TableWheelScroll = { horizontal: false, vertical: true };
  if (!host || !(e.target instanceof Element)) return none;
  const wrap = e.target.closest<HTMLElement>(TABLE_SCROLL_SELECTOR);
  if (!wrap || !host.contains(wrap)) return none;
  const maxLeft = Math.max(0, wrap.scrollWidth - wrap.clientWidth);
  if (maxLeft <= 0) return none;

  const unit = wheelUnit(e, wrap);
  const hasHorizontal = Math.abs(e.deltaX) > 0;
  const hasVertical = Math.abs(e.deltaY) > 0;
  const explicitHorizontal = Boolean(e.shiftKey) || hasHorizontal;
  const delta = explicitHorizontal ? e.deltaX || e.deltaY : e.deltaY;
  if (delta === 0) return none;
  const next = Math.min(Math.max(0, wrap.scrollLeft + delta * unit), maxLeft);
  if (next === wrap.scrollLeft) return none;
  wrap.scrollLeft = next;
  return {
    horizontal: true,
    vertical: !e.shiftKey && hasHorizontal && hasVertical,
  };
}

export interface WheelFallback {
  /** 是否已接管滚轮（原生失效后永久为 true） */
  readonly takeover: boolean;
  /**
   * 处理一次 wheel：返回 true 表示已由脚本滚动，调用方应 preventDefault。
   * 未接管且原生可能生效时返回 false，交给浏览器原生滚动。
   */
  handle(e: WheelLike, scroller: HTMLElement): boolean;
  reset(): void;
}

export function createWheelFallback(
  threshold: number = WHEEL_TAKEOVER_THRESHOLD
): WheelFallback {
  let misses = 0;
  let takeover = false;
  let last: { top: number; left: number; stuck: boolean } | null = null;

  return {
    get takeover() {
      return takeover;
    },
    handle(e: WheelLike, scroller: HTMLElement) {
      if (takeover) return scrollByWheel(e, scroller);
      const top = scroller.scrollTop;
      const left = scroller.scrollLeft;
      if (last && !last.stuck && top === last.top && left === last.left) {
        misses += 1;
      } else if (last) {
        misses = 0;
      }
      last = { top, left, stuck: wheelAtBoundary(e, scroller) };
      if (misses < threshold) return false;
      takeover = true;
      return scrollByWheel(e, scroller);
    },
    reset() {
      misses = 0;
      takeover = false;
      last = null;
    },
  };
}

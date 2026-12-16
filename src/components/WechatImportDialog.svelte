<script lang="ts">
  /**
   * WechatImportDialog —— 微信文件传输助手链接批量转 Markdown。
   *
   * 流程：检测(check) → 扫描链接(scan，含密钥提取) → 勾选 → 选输出目录 →
   * 转换(run，进度经 glim-reader://wechat-import-progress 事件推送) → 汇总。
   *
   * 迁移要点：
   * - Props + 回调 props（visible/onClose），标记结构对齐 GrantAccessDialog
   * - 后端结构化错误 {kind, message} 按 kind 分支映射指引文案（PdfExportError 先例）
   * - 上次输出目录持久化 localStorage（useExport 的 EDGE_PATH_KEY 惯例）
   * - 事件订阅跟随 run 生命周期：开始时 listen，结束/组件销毁时 unlisten
   */
  import { invoke } from "@tauri-apps/api/core";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import { openPath } from "@tauri-apps/plugin-opener";
  import { t } from "../i18n/locale.svelte.ts";
  import { loadJson, saveJson } from "../utils/storage.ts";

  interface Props {
    visible: boolean;
    onClose?: () => void;
  }

  let { visible, onClose }: Props = $props();

  interface WechatCheckResult {
    found: boolean;
    dataDir: string | null;
    wxid: string | null;
    dbCount: number;
    wechatPid: number | null;
    exePath: string | null;
    version: string | null;
    versionSource: string | null;
    strategy: string;
    keyCached: boolean;
  }

  interface WechatLink {
    url: string;
    title: string;
    desc: string;
    createTime: number;
  }

  interface ScanResult {
    links: WechatLink[];
    wxid: string;
    dataDir: string;
    version: string | null;
  }

  interface ProgressPayload {
    done: number;
    total: number;
    url: string;
    title: string;
    status: "fetching" | "ok" | "failed" | "skipped";
    file: string | null;
    error: string | null;
  }

  interface ImportSummary {
    ok: number;
    failed: number;
    skipped: number;
    cancelled: boolean;
    outDir: string;
  }

  /** 后端 WechatError 的 serde 形状 */
  interface TaggedError {
    kind: string;
    message: string;
  }

  const OUT_DIR_KEY = "glim-reader-wechat-outdir";

  let checkResult = $state<WechatCheckResult | null>(null);
  let checking = $state(false);
  /** 检测是否已发起：与 checkResult 解耦，避免后端返回 null 时 effect 反复重入 */
  let checkDone = $state(false);
  let scanning = $state(false);
  let scanError = $state<TaggedError | null>(null);
  let links = $state<WechatLink[]>([]);
  /** 勾选集合（URL 为主键） */
  let selected = $state<Record<string, boolean>>({});
  let outDir = $state<string>(loadJson<string>(OUT_DIR_KEY, ""));
  let skipExisting = $state(false);
  let running = $state(false);
  /** 每链接状态表（渲染进度列表用） */
  let progress = $state<Record<string, ProgressPayload>>({});
  let doneCount = $state(0);
  let totalCount = $state(0);
  let summary = $state<ImportSummary | null>(null);
  let unlisten: UnlistenFn | null = null;

  const selectedCount = $derived(
    links.filter((l) => selected[l.url]).length
  );
  const isUnsupported = $derived(checkResult?.strategy === "unsupported");
  const canRun = $derived(selectedCount > 0 && outDir !== "" && !running);

  // 打开对话框时自动检测一次（仅首次，避免覆盖已有扫描结果）
  // 门槛用 checkDone 而非 checkResult===null：后端返回 null 时 checkResult 仍为 null，
  // 若以它为条件，checking 每次回落都会重入，造成无限检测（微任务死循环）
  $effect(() => {
    if (visible && !checkDone) {
      void doCheck();
    }
  });

  $effect(() => {
    // 组件销毁兜底（对话框常驻 App 层，正常路径在 run 结束时解除）
    return () => {
      unlisten?.();
      unlisten = null;
    };
  });

  function handleOverlayClick(event: MouseEvent) {
    if (event.target === event.currentTarget && !running && !scanning) {
      onClose?.();
    }
  }

  async function doCheck() {
    checking = true;
    try {
      const result = await invoke<WechatCheckResult | null>("wechat_import_check");
      // null / undefined 归一为明确的「未找到」，不让 checkResult 停留在 null
      checkResult = result ?? notFoundResult();
    } catch (e) {
      console.error("wechat_import_check failed", e);
      checkResult = notFoundResult();
    } finally {
      checking = false;
      checkDone = true;
    }
  }

  /** 后端返回空结果或检测异常时的统一兜底，落为 found:false 的稳定状态 */
  function notFoundResult(): WechatCheckResult {
    return {
      found: false,
      dataDir: null,
      wxid: null,
      dbCount: 0,
      wechatPid: null,
      exePath: null,
      version: null,
      versionSource: null,
      strategy: "unsupported",
      keyCached: false,
    };
  }

  async function doScan() {
    scanning = true;
    scanError = null;
    links = [];
    selected = {};
    progress = {};
    summary = null;
    try {
      const result = await invoke<ScanResult>("wechat_import_scan_links");
      links = result.links;
      const next: Record<string, boolean> = {};
      for (const l of links) next[l.url] = true;
      selected = next;
    } catch (e) {
      scanError = normalizeError(e);
    } finally {
      scanning = false;
    }
  }

  function normalizeError(e: unknown): TaggedError {
    if (e && typeof e === "object" && "kind" in e) {
      return e as TaggedError;
    }
    return { kind: "Unknown", message: typeof e === "string" ? e : String(e) };
  }

  function scanErrorText(): string {
    if (!scanError) return "";
    switch (scanError.kind) {
      case "VersionNotSupported":
        return t("wechatImport.errVersionNotSupported", { version: scanError.message });
      case "NoPermission":
        return t("wechatImport.errNoPermission");
      case "KeyNotFound":
        return t("wechatImport.errKeyNotFound");
      case "DataDirNotFound":
        return t("wechatImport.errDataDirNotFound");
      case "WechatNotRunning":
        return t("wechatImport.errWechatNotRunning");
      case "Db":
      case "Fetch":
      case "Io":
        return t("wechatImport.errDb", { message: scanError.message });
      default:
        return `${t("wechatImport.scanFailed")}: ${scanError.message}`;
    }
  }

  async function pickOutDir() {
    const picked = await openDialog({ directory: true, multiple: false });
    if (typeof picked === "string" && picked) {
      outDir = picked;
      saveJson(OUT_DIR_KEY, picked);
    }
  }

  function selectAll(v: boolean) {
    const next: Record<string, boolean> = {};
    for (const l of links) next[l.url] = v;
    selected = next;
  }

  async function doRun() {
    if (!canRun) return;
    const chosen = links.filter((l) => selected[l.url]);
    running = true;
    summary = null;
    progress = {};
    doneCount = 0;
    totalCount = chosen.length;
    // 先订阅进度事件再发起任务，避免首条事件丢失
    unlisten?.();
    unlisten = await listen<ProgressPayload>(
      "glim-reader://wechat-import-progress",
      (event) => {
        const p = event.payload;
        progress = { ...progress, [p.url]: p };
        doneCount = p.done;
      }
    );
    try {
      summary = await invoke<ImportSummary>("wechat_import_run", {
        options: { outDir, links: chosen, skipExisting },
      });
    } catch (e) {
      scanError = normalizeError(e);
    } finally {
      unlisten?.();
      unlisten = null;
      running = false;
    }
  }

  async function doCancel() {
    try {
      await invoke("wechat_import_cancel");
    } catch {
      /* 取消失败可忽略（可能已结束） */
    }
  }

  async function openOutDir() {
    if (outDir) await openPath(outDir);
  }

  function fmtDate(createTime: number): string {
    try {
      return new Date(createTime * 1000).toLocaleDateString();
    } catch {
      return "";
    }
  }

  function hostOf(url: string): string {
    try {
      return new URL(url).host;
    } catch {
      return url;
    }
  }

  const btnBase =
    "btn cursor-pointer rounded-md border border-border bg-bg-btn px-[14px] py-1.5 text-[13px] text-fg hover:bg-bg-btn-hover disabled:cursor-not-allowed disabled:opacity-50";
  const btnPrimary =
    "btn primary cursor-pointer rounded-md border border-link bg-link px-[14px] py-1.5 text-[13px] text-white hover:bg-link disabled:cursor-not-allowed disabled:opacity-50";
</script>

{#if visible}
  <div
    class="wechat-import-overlay fixed inset-0 z-[60] flex items-center justify-center bg-[rgba(0,0,0,0.42)]"
    role="presentation"
    onclick={handleOverlayClick}
  >
    <div
      id="wechat-import-dialog"
      class="dialog flex max-h-[calc(100vh-80px)] w-[min(720px,calc(100vw-40px))] flex-col overflow-hidden rounded-[10px] border border-border bg-bg px-6 pb-[18px] pt-[22px] text-fg shadow-[0_20px_60px_rgba(0,0,0,0.35)]"
      role="dialog"
      aria-modal="true"
      aria-label={t("wechatImport.title")}
    >
      <div class="mb-3 flex items-center justify-between">
        <div class="text-base font-semibold">{t("wechatImport.title")}</div>
        <button
          class="{btnBase} wechat-close px-2 py-1"
          disabled={running || scanning}
          onclick={() => onClose?.()}>{t("wechatImport.close")}</button
        >
      </div>

      <div class="wechat-scroll min-h-0 flex-1 overflow-y-auto pr-1">
        <!-- 检测区 -->
        {#if checking}
          <div class="mb-3 text-[13px] text-fg-muted">{t("wechatImport.checkDetecting")}</div>
        {:else if checkResult === null}
          <div class="mb-3 text-[13px] text-fg-muted">—</div>
        {:else if !checkResult.found}
          <div class="mb-1 text-[13px] font-medium text-danger">{t("wechatImport.notFound")}</div>
          <div class="mb-3 text-[12px] leading-[1.7] text-fg-muted">
            {t("wechatImport.notFoundHint")}
          </div>
        {:else}
          <div class="wechat-env mb-3 rounded-md border border-border bg-bg-btn/50 p-3 text-[12px] leading-[1.8]">
            <div class="flex justify-between gap-3">
              <span class="text-fg-muted">{t("wechatImport.dataDir")}</span>
              <span class="truncate" title={checkResult.dataDir ?? ""}>{checkResult.dataDir}</span>
            </div>
            <div class="flex justify-between gap-3">
              <span class="text-fg-muted">{t("wechatImport.account")}</span>
              <span>{checkResult.wxid} · {t("wechatImport.messageDbs", { count: checkResult.dbCount })}</span>
            </div>
            <div class="flex justify-between gap-3">
              <span class="text-fg-muted">{t("wechatImport.version")}</span>
              <span>
                {checkResult.version ?? t("wechatImport.versionUnknown")}
                {#if checkResult.wechatPid !== null}
                  · {t("wechatImport.wechatRunning", { pid: checkResult.wechatPid })}
                {:else}
                  · {t("wechatImport.wechatNotRunning")}
                {/if}
              </span>
            </div>
            <div class="flex justify-between gap-3">
              <span class="text-fg-muted"></span>
              <span>
                {checkResult.strategy === "unsupported"
                  ? t("wechatImport.strategyUnsupported")
                  : t("wechatImport.strategyMemoryLiteral")}
                {#if checkResult.keyCached} · {t("wechatImport.keyCached")}{/if}
              </span>
            </div>
            {#if isUnsupported && checkResult.version}
              <div class="mt-1 text-danger">{t("wechatImport.unsupportedHint", { version: checkResult.version })}</div>
            {/if}
          </div>
        {/if}

        <!-- 扫描区 -->
        <div class="mb-3 flex items-center gap-2">
          <button
            class="{btnBase} wechat-scan"
            disabled={checking || scanning || running || !checkResult?.found || isUnsupported}
            onclick={() => void doScan()}>{scanning ? t("wechatImport.scanning") : t("wechatImport.scanButton")}</button
          >
          {#if scanning}
            <span class="text-[12px] text-fg-muted">{t("wechatImport.scanHint")}</span>
          {/if}
        </div>
        {#if scanError}
          <div class="wechat-error mb-3 rounded-md border border-danger/50 bg-danger/10 p-3 text-[12px] leading-[1.7] text-danger">
            {scanErrorText()}
          </div>
        {/if}

        <!-- 链接列表 -->
        {#if links.length > 0}
          <div class="mb-2 flex items-center justify-between text-[12px]">
            <span class="font-medium">{t("wechatImport.linksFound", { count: links.length })}</span>
            <span class="flex gap-2">
              <button class="wechat-selall cursor-pointer text-link hover:underline" onclick={() => selectAll(true)}>
                {t("wechatImport.selectAll")}
              </button>
              <button class="wechat-selnone cursor-pointer text-link hover:underline" onclick={() => selectAll(false)}>
                {t("wechatImport.selectNone")}
              </button>
            </span>
          </div>
          <ul class="wechat-links mb-3 max-h-[240px] overflow-y-auto rounded-md border border-border" role="listbox" aria-label={t("wechatImport.title")}>
            {#each links as link (link.url)}
              <li class="flex items-center gap-2 border-b border-border px-3 py-[6px] last:border-b-0">
                <input
                  type="checkbox"
                  class="wechat-link-check shrink-0"
                  bind:checked={selected[link.url]}
                  aria-label={link.title || link.url}
                />
                <span class="min-w-0 flex-1 truncate text-[13px]" title={link.title || link.url}>
                  {link.title || link.desc || link.url}
                </span>
                <span class="shrink-0 text-[11px] text-fg-muted">{hostOf(link.url)}</span>
                <span class="shrink-0 text-[11px] text-fg-muted">{fmtDate(link.createTime)}</span>
                {#if progress[link.url]}
                  <span
                    class="wechat-status shrink-0 text-[11px] {progress[link.url].status === 'ok'
                      ? 'text-success'
                      : progress[link.url].status === 'failed'
                        ? 'text-danger'
                        : 'text-fg-muted'}"
                  >
                    {progress[link.url].status === "ok"
                      ? t("wechatImport.statusOk")
                      : progress[link.url].status === "failed"
                        ? t("wechatImport.statusFailed")
                        : progress[link.url].status === "skipped"
                          ? t("wechatImport.statusSkipped")
                          : t("wechatImport.statusFetching")}
                  </span>
                {/if}
              </li>
            {/each}
          </ul>
        {:else if !scanning && scanError === null && links.length === 0 && checkResult?.found && !isUnsupported}
          <div class="mb-3 text-[12px] text-fg-muted">{t("wechatImport.linksEmpty")}</div>
        {/if}

        <!-- 输出目录 + 选项 -->
        <div class="mb-3 flex items-center gap-2">
          <span class="shrink-0 text-[13px] text-fg-muted">{t("wechatImport.outDir")}</span>
          <span class="min-w-0 flex-1 truncate rounded-md border border-border bg-bg-btn/50 px-2 py-1 text-[12px]" title={outDir}>
            {outDir || "—"}
          </span>
          <button class="{btnBase} wechat-pick shrink-0" disabled={running} onclick={() => void pickOutDir()}>
            {t("wechatImport.chooseOutDir")}
          </button>
          <label class="flex shrink-0 cursor-pointer items-center gap-1 text-[12px]">
            <input type="checkbox" class="wechat-skip" bind:checked={skipExisting} />
            {t("wechatImport.skipExisting")}
          </label>
        </div>

        <!-- 进度条 -->
        {#if running || summary}
          <div class="wechat-progress mb-3">
            <div class="mb-1 flex justify-between text-[12px] text-fg-muted">
              <span>
                {running ? t("wechatImport.running") : summary?.cancelled ? t("wechatImport.cancelled") : ""}
              </span>
              <span>{t("wechatImport.progress", { done: doneCount, total: totalCount })}</span>
            </div>
            <div class="h-[6px] overflow-hidden rounded-full bg-bg-btn">
              <div
                class="h-full rounded-full bg-link transition-[width] duration-200"
                style="width: {totalCount > 0 ? Math.round((doneCount / totalCount) * 100) : 0}%"
              ></div>
            </div>
            {#if summary}
              <div class="wechat-summary mt-2 text-[12px]">
                {t("wechatImport.done", {
                  ok: summary.ok,
                  failed: summary.failed,
                  skipped: summary.skipped,
                })}
              </div>
            {/if}
          </div>
        {/if}
      </div>

      <!-- 底部操作区 -->
      <div class="mt-3 flex items-center justify-between gap-2">
        <div class="flex gap-2">
          {#if summary || links.length > 0}
            <button class="{btnBase} wechat-rescan" disabled={running} onclick={() => void doScan()}>
              {t("wechatImport.rescan")}
            </button>
          {/if}
          {#if outDir && summary && summary.ok + summary.skipped > 0}
            <button class="{btnBase} wechat-open-dir" onclick={() => void openOutDir()}>
              {t("wechatImport.openOutDir")}
            </button>
          {/if}
        </div>
        <div class="flex gap-2">
          {#if running}
            <button class="{btnBase} wechat-cancel" onclick={() => void doCancel()}>
              {t("wechatImport.cancel")}
            </button>
          {/if}
          <button class="{btnPrimary} wechat-run" disabled={!canRun} onclick={() => void doRun()}>
            {t("wechatImport.runButton")}
          </button>
        </div>
      </div>
    </div>
  </div>
{/if}

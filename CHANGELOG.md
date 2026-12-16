# 更新日志

## [0.10.0] - 2026-12-17

### 新增
- **微信文件助手链接转 Markdown**：新增 Rust `wechat` 模块（环境检测 / 密钥提取 / 消息库解密 / 文件传输助手链接扫描 / 网页正文抓取转换）及 4 个 IPC 命令；前端新增 `WechatImportDialog`，覆盖「检测 → 扫描链接 → 勾选 → 选输出目录 → 批量转换 → 进度 / 汇总」全流程，全程本地处理不上传。微信 ≥ 4.1.13 不再在内存缓存密钥，自动提取暂不支持（界面给出版本提示）
- 左侧栏新增「微信导入」动作按钮（`wechat-import`，位于「编辑」之后），接入默认悬浮布局；经典布局顶部工具栏同步保留入口
- 单一 CM6 视图下新增块级富渲染（livePreview）：代码块 / 数学公式 / Mermaid 图表以 widget 就地渲染，隐藏行压 0 高消除块级内容下方虚空

### 变更
- 编辑器收敛为**单一 CM6 视图**（WYSIWYG）：删除预览 / 编辑二态与双字号；批注 / AI 选区与 TOC 统一改用 CM6 位置体系；页内查找统一走 `@codemirror/search`，导出改为离屏 markdown-it 渲染，不再依赖视图 DOM
- 悬浮布局左栏图标增至 16 个（新增「微信导入」），`LEFT_PANEL_META` 分组与相关测试索引同步

### 修复
- **CM6 语法高亮改 class 型规则**：WebKitGTK 不应用 CM6 内部 `.ͼN` style 标签，高亮此前从未生效；现以 `HighlightStyle.define` 输出 `.tok-*` 类、颜色在 `app.css` 用普通规则定义，亮 / 暗主题均可靠
- **Mermaid 渲染**：取消固定高度避免时序图等下半部分被裁；SVG 根 `font-family/size` 与白名单 presentation attribute 直写，修复 WebKitGTK 下连线标签压线、文字出框与黑块
- 修复滚动离开初始视口后正文空白（CM6 视口冻结），滚动条贴窗口右缘
- 修复左侧文字裁切与标题行高抖动
- **微信检测 null 重试死循环**：检测结果 `null` 或调用异常统一归一为「未找到」稳定状态，`checkDone` 与结果解耦，杜绝 `$effect` 无限重试

### 工程
- 版本号升至 0.10.0（`package.json` / `Cargo.toml` / `tauri.conf.json`）
- 新增 `WechatImportDialog` 组件测试（含 null 检测不重入回归）与 `AppMount` 左侧栏接线测试；全量 819 用例通过（48 文件），`pnpm check` 0 errors / 0 warnings
- `.mimosa/` 工具缓存目录加入 `.gitignore`

---

## [0.9.1] - 2026-11-02

### 新增
- **内联 data URI 图片渲染**：扩展 markdown-it `validateLink` 白名单放行 `data:image/svg+xml`（默认仅 gif/png/jpeg/webp），内联 SVG 图片可直接渲染；`javascript:`、`data:text/html` 等危险协议仍被拒绝，DOMPurify 净化与 Tauri CSP 继续兜底
- **AI 导出损坏链接自动清洗**：新增 `sanitizeInlineUrlSmartChars`，parse 前自动修复行内图片/链接 URL 中的智能引号（`‘’“”` → `%27`/`%22`）与未编码空格（→ `%20`）——ChatGPT 等工具导出的 Markdown 常见损坏可正常渲染；URL 边界按括号平衡扫描定位，兼容含裸括号的 SVG data URI（如 `translate(-249,...)`）；围栏代码块、行内代码与正文文本均不受影响
- 授权根之外的目录：打开其中文档时弹出**授权提示**，确认后为该目录追加会话级读写授权（Rust `allow_dir` → `fs_scope().allow_directory(dir, true)`）并自动重试，拒绝则维持原错误提示；i18n 新增 `grant.*` 中英文案

### 修复
- 启动优化续（渲染引擎移出主线程）：标题大纲提取改为 **Web Worker 执行**（新增 `extractHeadingsOffThread` 与 Worker `headingsOnly` 协议，主线程不再同步 tokenize 大文档）；`markdownEngine`（markdown-it 及插件）改由 Worker / 主线程兜底经**动态 import** 加载，`dompurify` 拆为独立 `vendor-dompurify` 分包——实测入口 `index` chunk 静态依赖不再包含 `vendor-markdown`，启动主线程静态 JS 再减约 191KB（gzip 约 79KB）。`extractHeadings` 转为异步，失败回退空大纲（仅首次告警），不阻断文件打开/会话恢复
- 启动优化续（编辑器预加载）：CodeMirror 编辑器模块在首屏就绪后于浏览器空闲时段预加载（`requestIdleCallback`，3s 超时兜底；不支持时退回 2s 定时器），首次进入编辑模式零等待；卸载时取消预加载句柄
- 修复 release 启动卡顿/空白停顿的问题：原窗口配置 `visible:false` 且从未显式 `show()`，叠加 `window-state` 记住隐藏态，release 下窗口持续不可见；先改为显式 show 后又存在「窗口先显示空白、再等恢复渲染」的停顿体感。现引入**启动 splash** 方案——`index.html` 内联纯静态 splash（品牌名 + 旋转指示器，零 JS/外部依赖，主窗口首帧即渲染），`tauri.conf.json` 窗口恢复 `visible:true`，前端 `App.svelte` 在首屏内容（激活标签 markdown）挂载就绪后淡出并移除 splash（`dismissSplash`）。点击即见反馈、内容就绪平滑过渡，彻底消除空窗期
- 修复启动卡顿的剩余主线程阻塞——**CodeMirror 编辑器随首屏静态加载**：`App.svelte` 原先静态 `import MarkdownEditor`，使其依赖的 CodeMirror 全量（`vendor-codemirror` ~613KB / gzip ~210KB，是体积最大的启动期主线程依赖）在启动时即被解析并执行，抢占首帧渲染与 splash 动画的 CPU。现改为**按需动态加载**：`App.svelte` 移除静态 import，由 `ensureEditorModule()` 在首次进入编辑模式时 `import()` 编辑器组件（并发调用共享同一 in-flight Promise，加载失败可重试），加载完成前显示占位。实测 Vite 产物入口 `index` chunk 的静态依赖不再包含 `vendor-codemirror`，启动主线程静态 JS 减少约 613KB（gzip 约 210KB），CodeMirror 拆为进入编辑模式时才拉取的独立 chunk
- 修复「转 Svelte 5 后启动变慢」的根因——**主线程启动期同步阻塞 highlight.js**：原 `markdownEngine.ts` 顶层 `import hljs from "highlight.js"`（注册全部语言，全量 ~983KB）被主线程可达模块（useMarkdown / 文件树等）静态引用，导致主线程首屏同步加载并执行 hljs，阻塞首帧绘制。现改为**仅 Worker 线程加载**：`createMarkdownIt(hljs?)` 接收可选 hljs 实例，主线程不传（代码块回退纯转义，主线程只做大纲提取 / DOMPurify 无需高亮），Worker（`markdown.worker.ts`）内部静态 import hljs 并注入——hljs 完全移出主线程启动路径，首屏不再同步执行该重块
- 修复 `~/.config`、`~/.local` 等隐藏目录中的文档无法打开的问题：Tauri fs 插件 Unix 默认 `requireLiteralLeadingDot=true`，ACL 模式 `$HOME/**` 的通配符不能匹配以 `.` 开头的路径分量，导致 `readTextFile` 报 `PathForbidden`。现于 `tauri.conf.json` 设置 `plugins.fs.requireLiteralLeadingDot: false`，实测授权根内任意深度隐藏目录（含隐藏子目录）均可读取
- 启动优化续（编辑器预加载按编辑意图门控）：原启动后无条件空闲预加载 CodeMirror（~613KB / gzip ~210KB），纯阅读用户也被迫拉取。现仅在用户此前使用过编辑模式（localStorage 记录 `glim-reader-editor-used`）时才空闲预加载，并新增左侧「编辑」按钮的**悬停预取**；首次编辑经按需 import 兜底，纯阅读用户不再加载编辑器
- 启动优化续（消除渲染双解析）：打开/激活文档时改为**一次完整渲染同时产出标题大纲与 HTML 并缓存**（新增 `extractHeadingsWithRender` 与 `renderMarkdownFull`，`renderCache` 新增与 HTML 同键的 `markdownHeadingsCache`），随后的 MarkdownView 渲染直接命中缓存，消除「先仅提取大纲、再渲染 HTML」的重复解析；实时编辑用的 `extractHeadings`（仅大纲）亦命中同一缓存
- 修复浮层内嵌 AI 面板动作回调未接线（死链）：`FloatPanelContent` 的 `onCopyAi/onRunAiAction/onApplyAiResult` 在 App 侧自迁移前即未绑定，浮层 AI 面板按钮无响应；现全部接线，并新增 `useAiPanel.setSelection` 使打开浮层 AI 面板时带入当前选区（不弹模态面板）；同时把 `runAction` 的错误展示由「面板可见性」改为显式的 `closedByUser` 标志，修复内嵌面板（`visible` 恒 false）失败被静默吞掉的问题

### 工程
- 新增 `sanitizeInlineUrlSmartChars` 回归测试（8）：链接清洗、双引号形态、括号不平衡原样保留、干净 URL 幂等、同段落多图清洗、**行内代码保护**（回归发现行内代码 span 内图片语法被误清洗，已修复——以私有区占位符提取还原）、空串/无链接文本、嵌套方括号不崩溃；另含 svg data URI 渲染、png 不回归、危险协议拒绝与用户原始损坏 URL 端到端用例；全量 710 用例通过（42 文件）
- 新增 `editorPreload`（3）、`useMarkdown`（单次渲染/缓存复用 5）、`useAiPanel`（`setSelection` + 内嵌面板错误展示 2）、`LeftRail`（悬停预取 1）、`AppMount`（浮层 AI 面板接线 1）单测；全量 586 用例通过
- 新增 `lazyComponent`（`createLazyLoader`：幂等 / 并发 in-flight 去重 / 失败可重试）单测（4）；`AppMount` 新增「编辑器按需加载」集成测试（首次进入编辑模式握手、快速进入→退出不误定位），编辑器以轻量替身 `MarkdownEditorStub` 注入以避免 jsdom 加载 CodeMirror；`useMarkdown` 补「大纲提取失败回退空大纲」用例；全量 577 用例通过
- 修正 `markdownEngine` 陈旧单测：hljs 高亮迁至 Worker 后，该用例仍按无 hljs 注入的主线程实例断言高亮，导致失败；现按 Worker 路径注入 hljs，并新增「主线程无注入时代码块回退纯转义」的独立断言，防止主线程回退路径静默回归（全量 570 用例通过）
- 新增 `useFsAuthorize`（8）与 `GrantAccessDialog`（5）单测，覆盖授权错误识别、拒绝/授权后重试、提示未决期并发拒绝、弹窗渲染与 emit；全量 561 个用例通过
- Svelte 5 + Tailwind 4 迁移完成：前端全量迁移至 Svelte 5（runes）+ Tailwind CSS 4 工具类；移除 Vue 工具链依赖（`vue`/`pinia`/`vue-i18n`/`@vitejs/plugin-vue`/`@vue/test-utils`/`eslint-plugin-vue` 等 -86 包）与 `src/legacy-components.css` 遗留样式表，i18n 改为 Svelte 5 runes 自研实现；`pnpm check` 全绿（svelte-check 0/0、eslint 0、vitest 32 文件 569 用例、vite build ✓）

### 文档
- README（中/英）「阅读」新增「内联 data URI 图片」：svg data URI 直接渲染与 AI 导出损坏链接自动清洗说明
- README（中/英）新增「性能与启动」：启动 splash、Worker 内高亮与解析、大纲提取在 Worker、编辑器按需/按编辑意图预加载、单次渲染复用
- README（中/英）新增「文件访问与授权」：13 个预置授权根、隐藏目录覆盖范围、运行时授权提示、会话级生效说明

---

## [0.8.2] - 2026-09-14

### 新增
- Mermaid 图表点击放大：点击任意 Mermaid 图表进入全屏查看器，支持滚轮缩放、拖拽平移、`F` 全屏切换、方向键平移、`+/-/0` 缩放控制
- 统一查看器：图片与 Mermaid 图表共用同一套全屏查看器交互（工具栏按钮、键盘快捷键、拖拽/滚轮缩放）
- 图片左键点击直接放大（替代原右键菜单方式），悬停显示放大镜光标提示

### 修复
- 修复 Mermaid 图表在查看器中放大后内容不可见的问题：保留 SVG 的 `width`/`height` 属性提供初始渲染尺寸，清理内联 `style` 中的 `height:100%`/`width:100%` 撑满容器行为，正则增加负向断言防止误删 `max-width`/`min-width`
- 修复 Mermaid SVG 在暗色主题下连线/文字不可见：查看器内注入暗色适配样式（文字填充 `#e0e0e0`、连线 `#aaa`、标签背景半透明）
- 修复 Mermaid SVG 清晰度：注入 `shape-rendering: geometricPrecision` + `text-rendering: optimizeLegibility`

### 变更
- i18n 新增 `mermaid.*` 命名空间（zoom/zoomIn/zoomOut/reset/fullscreen/exitFullscreen/close/hint），中英文同步

---

## [0.8.1] - 2026-08-15

### 修复
- 修复关闭帮助 / AI 等悬浮面板后搜索框位置不恢复的问题：`FloatingPanel` 关闭后仍驻留 DOM 250ms（滑出动画），立即重算仍读到面板宽度导致偏移残留。现于面板真正卸载后（300ms 结算窗口，每次关闭重置计时）再重算一次恢复原位，并补充 `left` 过渡动画平滑移动。
- 修复标签页恢复期间窗口关闭的竞态：新增 `appDisposed` / `restoreInFlight` 守卫，组件卸载后异步续体中止装配并平衡 suppress，防重入重复恢复。
- 修复复制标题文本时夹带隐藏锚点链接的问题：`.header-anchor` 增加 `user-select: none`，阻止其被选入文本范围；悬停显示 `#` 交互不受影响。

### 工程
- 新增 `SearchPanel`（16）、`BookmarkPanel`（14）组件测试，覆盖渲染/聚焦/防抖/并发丢弃/分组高亮/书签增删与确认清除等交互；`AppMount` 补充「恢复中断」与「搜索框位置恢复」回归测试。

### 文档
- README（中/英）补齐图片右键菜单与全屏预览、外部修改检测（自动重载 / 行级差异视图）、自动重载白名单、`Ctrl+Shift+R` 审阅批注快捷键；修正快捷键表 `Ctrl+E` 重复问题。

---

## [0.8.0] - 2026-08-15

### 修复
- 修复大纲悬浮窗口点击无法跳转的问题：根因是 `App.vue` 中 `useSectionMarkers` 在 `useTabs` 之前初始化，其立即执行的 watcher 同步求值 computed 时触发 `activeTab` 暂时性死区（TDZ）异常，导致整个应用启动崩溃。已调整声明顺序并新增挂载回归测试。

### 优化
- 多文档启动提速：标签页恢复改为有界并发（4 个 worker）并行读取文件，标签顺序保持不变；大纲提取只对激活标签同步执行，后台标签延迟到激活时再提取，大文档启动不再逐文件阻塞主线程。
- 文件监听去重：`watch_path` 按目录去重（同一会话 N 个文件同目录只发 1 次 IPC），无活动 watcher 时跳过，start/stop 时清空注册以匹配 Rust 端 debouncer 生命周期。
- 最近文件列表批量写入：多文档恢复时一次置顶去重并只写一次 localStorage（原为每文件一次 JSON 序列化）。
- 实测基准：8 个文档 × 80ms 模拟读取的恢复场景，读取阶段约 178ms（串行估算 640ms），提速约 3.6 倍，最大并发恰为 4。

### 变更
- 导出菜单可访问性升级：`role=menu/menuitem` + `aria-label` + `id`；支持方向键（含禁用项跳过）/ Home / End / Esc 键盘导航；打开时聚焦首项、关闭时焦点归还触发按钮（Tab 关闭不抢焦点）；工具栏导出按钮补充 `aria-expanded` / `aria-haspopup` / `aria-controls`。

### 工程
- 恢复被空桩替换的真实导出/打印逻辑（HTML / DOCX / PDF / 系统打印、pandoc 与 Edge 引擎探测）。
- 悬浮面板内容全面类型化（`TreeNode` / `RecentItem` / `AiPanelState` / `AiAction`），移除废弃的模板断言。
- 新增单元测试：`useFileWatcher`（目录去重与生命周期）、`ExportMenu`（键盘导航 / 焦点管理 / ARIA）、`AppMount`（挂载回归与并发恢复基准）、`useHistoryStore`（批量写入语义）。

---

## [0.7.1] - 2026-08-13

### 新增
- 左侧悬浮菜单新增帮助面板（❓）：包含使用说明、快捷键列表、标签页操作、批注功能、搜索功能等常用操作指南。
- 左侧悬浮菜单新增语言切换（🌐）和主题切换（🌓）按钮，位于工具分组末尾，点击即可快速切换，无需打开设置面板。
- 语言切换按钮动态显示当前语言：中文环境显示"中"，英文环境显示"En"。
- 编辑/预览切换按钮根据当前模式动态变换图标：预览模式显示 ✎（编辑），编辑模式显示 👁（预览）。

### 工程
- 代码质量重构：引入 Pinia 状态管理，将 App.vue 的局部状态迁移到 Store。
- 提取 `useFileManager`、`useKeyboardHandlers`、`useUnsavedDialog` 组合式函数，将文件操作、键盘事件、未保存对话框逻辑解耦。
- 修复 Ctrl+S 快捷键在编辑模式下不生效的问题（target 从 "app" 改为 "both"）。
- 删除约 300+ 行冗余本地状态和函数，App.vue 从 1877 行缩减到约 1550 行。

### 优化
- 左侧菜单按钮分组调整：导航 → 内容 → 动作（新建/打开/导出/编辑）→ 工具（AI/设置/帮助/语言/主题）。

---

## [0.7.0] - 2026-08-09

### 新增
- AI 提供商扩展至 5 类：Ollama（本地默认，无需 API Key）、OpenAI 兼容（含 DeepSeek / 智谱 / 火山方舟 / OpenRouter 等）、Anthropic Claude、Azure OpenAI、Google Gemini（后四类需 API Key）。
- 各服务类型内置常见服务地址示例与填写提示（如 Ollama 默认 `http://localhost:11434`、Azure 资源域名、Gemini / Anthropic 原生接口），服务地址自动补全 `/chat/completions`、`/v1/messages`、`/v1beta/models/{model}:generateContent` 等接口路径。
- Azure OpenAI 新增「部署名称」字段，用于拼 `/openai/deployments/{deployment}/chat/completions` 路径。
- 设置弹窗划分为「阅读 / AI / 其他」三个标签页，AI 配置集中在 AI 标签页。
- 配置即启用：编辑任一服务配置项（服务类型 / 地址 / Key / 模型 / 部署）自动打开 AI 面板，避免「填好配置仍提示未启用」。
- 选区浮动工具栏重构为三带横排布局（剪贴板 / AI / 批注），磨砂玻璃浮层，z-index 提升至 46，避免屏幕边缘被其他浮层遮挡；AI 组以强调色突出。

### 变更
- AI 校验放宽：仅 baseUrl 为必填；Azure 以部署名称替代模型字段；除 Ollama 外均要求 API Key。
- i18n 新增设置标签页、各 AI 服务商与部署名称文案（zh-CN / en-US）。

### 优化
- 数学公式解析修复：`$$x$$` 类同行成对 `$$` 不再误配对产生游离 `$`；正确处理转义 `\$`，保证其后合法的 `$x$` 数学仍生效。
- Markdown 渲染引擎重构：抽取 `markdownEngine` / `markdownWorkerClient` / `useMarkdown` / `clipboard` 等组合式函数，渲染流程与主题切换进一步解耦。

### 工程
- 接入 `@vitest/coverage-v8`，补充单元测试：AnnotationToolbar、Banner、LeftRail、TabBar、aiProvider、useTabs、clipboard、markdownEngine、mathPlugin、useMarkdown、MarkdownView 等，覆盖面板与 AI 配置逻辑。

## [0.6.0] - 2026-08-05

### 新增
- 悬浮布局（智能悬浮侧栏）：左侧 40px 工具栏 + 右侧章节标记点窄条 + 磨砂玻璃浮层，正文全宽沉浸，不因侧栏/Tab 栏被压缩。
- 左侧工具栏 12 个 SVG 图标（现代线性风格），按导航 / 内容 / 工具 / 动作分组：文件树、最近文档、搜索、批注列表、书签、AI、设置、新建、打开文件、打开文件夹、导出、编辑/预览切换。
- 右侧章节标记点：当前章节 / 已读 / 未读状态圆点 + 书签方块标记，点击跳转、悬停跟随鼠标显示完整标题 tooltip，滚动联动高亮。
- 顶部悬浮 Tab 条：常驻显示，当前文档文件名即各 Tab 项，支持切换/关闭/右键菜单；编辑模式下仍可切换文档。
- 7 个浮层面板：文件树、最近文档（🕐）、全文搜索（🔍）、批注列表（✏️）、书签（🔖）、AI 助手（🤖）、快速设置（⚙️），均支持滑入/滑出动画与 1.5s 超时自动收回。
- 大纲浮层增强：标题搜索（过滤高亮）、Ctrl+点击折叠/展开目录、父标题层级高亮、全部展开/折叠。
- 选区菜单新增「复制」「粘贴」：复制选中文本到剪贴板；粘贴将剪贴板内容以新增批注写入选区。
- 经典 / 悬浮双布局切换：设置面板与工具栏按钮均可切换，偏好持久化；悬浮布局默认开启。
- 响应式断点：桌面宽屏 / 小屏 / 平板 / 手机四档；移动端底部 48px 工具栏、浮层从底部弹出。

### 变更
- 顶部工具栏在悬浮布局下隐藏，其功能（新建/打开/导出/设置/主题/编辑切换等）迁移至左侧悬浮工具栏与快速设置面板。
- 左栏图标由 emoji 更换为 SVG 线性图标（PanelIcon 组件），随主题色自适应。
- 默认编辑字号由 14px 调整为 16px。
- 设置窗口 AI 配置（服务地址/模型名称/API Key）输入框字体调整为 12px，与整体界面协调。
- 悬浮 Tab 条 z-index 提升至 60，位于左右悬浮控件之上。

### 清理
- 移除经典固定侧栏代码（`useResizable`、`showFileTree`/`showToc`/`leftMode` 等状态与模板）。
- 抽取通用路径工具 `src/utils/path.ts`，统一 `basename`/`dirOf` 消除重复实现。
- 顶部工具栏抽取为独立 `Toolbar.vue` 组件，导出菜单抽取为独立 `ExportMenu.vue`。

### 工程
- 新增单元测试：`useFloatLayout`（18）、`FloatingPanel`（14）、`LeftRail`（7）、`useSectionMarkers`（8），全量 279 测试通过。

## [0.5.0] - 2026-08-04

### 新增
- CriticMarkup 批注（Phase 1）：选中文本后浮动工具栏出现，支持删除、新增、替换、高亮、评论五种批注类型，即时应用 CriticMarkup 语法标记。
- 一键复制给 AI：将全文（含 CriticMarkup 批注）填入模板，通过剪贴板写入，供用户粘贴到 AI 对话审阅。
- 审阅面板（Phase 2）：解析文档中的 CriticMarkup 批注，逐条显示类型、行号、内容，支持逐条接受/拒绝与全部接受/全部拒绝，点击条目可聚焦到文档对应行。
- AI 面板（Phase 3）：选中文本后可执行摘要、翻译、解释，或按批注改写全文；结果以 Markdown 渲染展示，支持复制结果与应用到文档。
- AI 提供商配置：支持 Ollama（本地默认，无需 API Key）与 OpenAI 兼容服务（需 API Key），配置持久化，经 Tauri http 插件绕过 CSP/CORS 限制。

### 变更
- 项目产品名正式更改为 glim-reader。
- 更新 CI 配置，升级 action 至 Node 24 运行时。
- 测试文件结构调整，移动至与源文件同目录。

### 修复
- 修复 Windows 目标编译失败（pandoc_cmd 缺少 mut）。
- 修复 CI 中 pnpm 缺失与版本解析失败问题。

## [0.4.0] - 2026-08-03

### 变更
- 文件树改为懒加载、非递归：Rust 端 `list_md_files` 更名为 `list_dir`，仅列出指定目录的直接子项（目录 + Markdown 文件），不再递归扫描整棵树；新增 `get_home_dir` 命令返回用户主目录。
- 文件树默认全部折叠，点击目录三角符号才加载并展开下一级（仅一级，不递归）；顶部保留 `..` 返回上一级目录入口。
- 启动逻辑调整：有历史文档时文件树根目录为激活文档所在目录（显示其平级内容）；无历史文档时根目录为用户主目录。
- 文件树刷新时保留已展开目录的展开状态与子级内容，仅沿已展开层级单层刷新，不递归全树。
- README.md 与 README.en.md 按当前功能重写：文件树描述由"递归扫描"更正为"懒加载、非递归"，补齐快捷键表（`Ctrl+H` 替换、`Ctrl+G` 跳转行、`Ctrl+P` 打印、`Ctrl+,` 设置、`Ctrl+滚轮` 缩放）、打印导出、设置项等，版权继承部分保留。

### 清理
- 移除 `useFileTree` 中无读取方的 `glim-reader-root` localStorage 写入与未使用的 `changeRootDir` 导出。
- 修正 `start_watch` 中过时的递归建 watch 方案注释，与当前 NonRecursive 监听实现保持一致。

## [0.3.4] - 2026-07-23

### 修复
- 刷新按钮不再跳转到文件夹中第一个文件：刷新后保持当前文件不变，保留滚动位置（预览模式）和光标行号（编辑模式），同时刷新文件树以更新新增和删除的文件。
- 修复编辑模式下选中文字高亮不明显的问题：使用 `drawSelection` 将选区绘制为独立图层，弱化当前行背景，提高选中色不透明度（亮色模式改用 VS Code 风格浅蓝色），在当前行和普通行上均清晰可辨。

## [0.3.3] - 2026-07-23

### 新增
- 窗口位置和大小记忆：关闭应用时自动保存窗口几何状态，下次启动恢复上次的位置和大小。感谢 @andychey 贡献（#15）。

## [0.3.2] - 2026-07-21

### 新增
- 设置弹窗新增"快捷键"面板：点击"查看快捷键"按钮可查看所有快捷键，支持自定义绑定。点击键帽进入录制态，按下新的组合即可更改；冲突时自动检测并提示冲突项；支持逐项重置和全部重置。自定义快捷键持久化保存，重启后保留。
- 全局快捷键和 CodeMirror 编辑器快捷键（加粗、斜体、下划线、高亮、行内代码等）均可自定义。
- 工具栏按钮 tooltip 显示当前生效的快捷键，自定义后自动更新。

## [0.3.1] - 2026-07-21

### 新增
- 设置弹窗新增"大纲位置"选项（左侧/右侧）：选择左侧时大纲作为左侧栏 tab 显示、工具栏大纲按钮隐藏；选择右侧时大纲在右侧独立面板、左侧栏仅显示文件和搜索。默认右侧。
- 左侧栏新增"大纲"tab（Files | Search | Outline），可将大纲放在左侧使用；右侧独立大纲面板保留，两者可同时显示，各自独立折叠状态。
- 大纲支持分级展开折叠：有子标题的标题显示 ▶/▼ 箭头点击切换，顶部提供"全部展开/全部折叠"按钮；切换文档时自动重置折叠状态。

## [0.3.0] - 2026-07-20

### 新增
- 导出 PDF/HTML/DOCX 时，保存对话框默认路径改为源文件同目录同名文件（如 `abc.md` 导出 PDF 默认为同目录 `abc.pdf`）。感谢 @openxin2023 贡献（#13）。

## [0.2.9] - 2026-07-13

### 新增
- 编辑模式增加 `Ctrl+鼠标滚轮` 缩放字体，与现有 `Ctrl+=/-` 快捷键并存，两模式分流（编辑模式调编辑器字号，预览模式调阅读字号）。
- 新增 `Ctrl+O` 打开文件快捷键。
- 空状态区域展示最近使用文件列表：无文件打开时自动列出最近 10 个文件，点击直接打开；展示前用 `exists()` 预检查文件存在性，已删除或移动的文件自动过滤；提供"清除列表"按钮。

### 修复
- 修复编辑模式下选中文字高亮不明显的问题：选中色改为主题感知（浅色模式 `rgba(9,105,218,0.3)`，深色模式 `rgba(100,160,255,0.3)`），在当前行背景上清晰可辨。

## [0.2.8] - 2026-07-10

### 新增
- 编辑模式支持直接粘贴图片：在编辑模式下 `Ctrl+V` 粘贴截图或剪贴板图片，自动保存到当前 Markdown 文件同目录的 `images/` 文件夹，并在光标位置插入 Markdown 图片链接。支持 PNG/JPEG/GIF/WebP/BMP 格式。

### 修复
- 修复编辑模式下点击导出 PDF/HTML/DOCX 或打印时，红色错误提示会替换整个编辑器导致界面卡死、无法切回预览模式的问题。错误提示现在改为顶部可关闭的横幅，不再遮挡编辑器和预览区，5 秒后自动消失。

## [0.2.7] - 2026-07-08

### 新增
- 编辑模式支持自主放大/缩小字体：快捷键 `Ctrl+=` 放大、`Ctrl+-` 缩小、`Ctrl+0` 重置，两模式分流（编辑模式调编辑器字号，预览模式调阅读字号）。
- 设置弹窗新增"编辑器字号"滑块（12-24px），与阅读字号滑块并列，可精确调节。
- 编辑器字号持久化记忆，重启后保留。

### 变更
- 预览/编辑模式切换快捷键从 `Ctrl+/` 改为 `Ctrl+E`。

## [0.2.6] - 2026-07-06

### 修复
- 修复点击"打印 / 系统 PDF"无任何反应的问题：Tauri 2 的 WebView2 会拦截 `window.open`，导致原打印流程静默失败。改为通过隐藏 iframe 承载打印内容并调用 `contentWindow.print()` 弹出系统打印对话框，不再依赖 `window.open`。
- 补充打印流程的错误处理，构建打印 HTML 失败时不再被静默吞掉。

## [0.2.5] - 2026-07-03

### 新增
- 设置弹窗新增“Word 导出模板”选项：可选择一个 `.docx` 作为 pandoc 样式参考文档（`--reference-doc`），导出 DOCX 时静默使用该模板控制字体、标题和段落样式；未设置时按默认方式导出，行为不变。

## [0.2.4] - 2026-07-02

### 修复
- 修复 Mermaid 流程图节点文字不显示的问题：SVG 输出不再经过 HTML sanitize 清洗，改为在 SVG DOM 中仅剥除 `<script>` 与事件/`javascript:` 属性，保留节点文本结构。

## [0.2.3] - 2026-07-01

### 新增
- 设置弹窗新增“检查更新”入口，显示当前版本并检查 GitHub Releases 最新版本。
- 检测到新版本时可直接打开最新 Release 下载页。

### 工程
- 接入 Tauri opener 插件，用系统默认浏览器打开外部下载页面。
- 新增 `.claude/` 本地配置目录忽略规则。

## [0.2.2] - 2026-06-30

### 新增
- 新增 YAML Front Matter 解析与预览：Markdown 顶部 `---` 元数据会显示为 Front Matter 信息卡片，正文和大纲会剥离元数据后渲染。
- 编辑模式新增 Markdown 格式快捷键：`Ctrl+B` 加粗、`Ctrl+I` 斜体、`Ctrl+U` 下划线、`Ctrl+L` 高亮、`Ctrl+Shift+\`` 行内代码。
- 新增 `Ctrl+/` 在预览与编辑模式之间快速切换。
- 设置页新增 Windows 当前用户文件关联注册入口，将 MD Reader 写入 `.md / .markdown / .mdx` 的“打开方式”列表。
- 新增宽表格测试文档，便于验证超宽表格横向滚动表现。

### 优化
- 导出 HTML/PDF/DOCX 对话框标题和阅读设置字体选项支持中英文切换。
- Mermaid SVG 渲染结果增加 DOMPurify 清理，错误信息改为安全文本写入。
- 导出远程图片内联时阻止请求本机和私有网络地址。
- 打印改用 Blob URL 打开临时页面，减少 `document.write()` 带来的阻塞和兼容问题。
- 限制历史滚动位置缓存数量，避免长期使用后本地存储无限增长。
- 预览/编辑模式切换时按 Markdown 源码行同步视口位置，减少长文档切换后位置跳变。

### 修复
- 修复全局搜索结果高亮在包含特殊 HTML 字符时的转义和匹配处理。
- 修复数学公式解析中 `$   $` 这类纯空白内容未被过滤的问题。
- 修复文件树同名目录可能共用折叠状态的问题。
- 修复超宽表格在阅读区内被截断的问题，现在表格会通过包装层横向滚动。
- 修复右侧大纲目录内容过长时没有滚动条、下方条目被裁剪的问题。
- 修复通过文件关联或右键“打开方式”启动时可能仍显示上次阅读文件的问题：直接启动仍恢复上次会话，通过文件启动时会优先激活传入文件。

## [0.2.1] - 2026-06-29

### 新增
- 新增“新建”入口和 `Ctrl+N` 快捷键：可先选择保存路径，再创建空 Markdown 文件并直接进入编辑模式。
- 新建文件支持覆盖同名文件，便于快速重建空白 Markdown 文档。

### 优化
- 预览模式当前文档查找栏改为窗口悬浮显示，滚动长文档时不会被页面内容滚走。
- 编辑模式打开查找时自动聚焦并选中搜索输入框，点击工具栏查找或按 `Ctrl+F` 后可直接输入关键词。
- 编辑模式新增查找匹配计数浮层，显示类似 `1/4` 的当前匹配位置和总匹配数。
- 编辑模式查找计数改为节流和流式统计，减少大文档搜索时的同步扫描开销。

### 修复
- 修复空 Markdown 文件无法正常进入编辑/另存为/查找流程的问题。
- 修复从编辑模式切回预览模式后，旧的预览搜索内容和高亮可能残留的问题。

## [0.2.0] - 2026-06-26

### 新增
- 新增多标签页：可同时打开多个 Markdown 文件，工具栏下方水平标签栏显示文件名、未保存圆点和关闭按钮。
- 标签支持点击切换、中键关闭，再次打开已打开的文件会聚焦到对应标签而非重复打开。
- 每个标签独立保留原始内容、未保存草稿、编辑/预览模式、大纲和滚动位置，切换标签即恢复现场。
- 应用重启后恢复上次打开的标签列表与激活项（不持久化未保存草稿），并迁移旧的单文件恢复记录。
- 文件外部变更按路径分发到对应标签：非活动且无未保存修改的标签静默重载，活动或脏标签弹出冲突提示。
- 关闭带未保存修改的标签或退出窗口时，逐个弹出三选项确认（保存/不保存/取消）。
- 新增 CodeMirror Markdown 源码编辑模式，支持预览/编辑切换、行号、折叠、括号匹配、查找/替换和跳转行。
- 新增手动保存与另存为，`Ctrl+S` 改为保存当前文件，`Ctrl+Shift+S` 用于另存为。
- 新增未保存修改保护：切换文件、关闭窗口、关闭文件夹和外部文件变更时提示保存、放弃或取消。

### 修复
- 修复接入未保存修改保护后，点击窗口右上角关闭按钮无法退出应用的问题：补充 `core:window:allow-destroy` 权限，并在无未保存修改时不拦截关闭、直接走系统默认关闭，仅在有未保存修改时拦截并弹窗确认。

### 工程
- 新增 `vendor-codemirror` Vite 分包，隔离 CodeMirror 相关依赖。
- 在 `capabilities/default.json` 增加 `core:window:allow-destroy`，使前端确认未保存修改后可调用 `destroy()` 退出窗口。

## [0.1.2] - 2026-06-25

### 新增
- 支持界面中英双语切换：跟随系统语言，顶部工具栏 `中/EN` 按钮手动切换，持久化记忆。
- GitHub README 支持中英双语：默认英文 README.md，中文 README.zh-CN.md，顶部互相跳转。
- 暗色模式下原生窗口标题栏（Mica 背景）随应用主题同步切换为深色。

### 优化
- 保持浅色主题原有 GitHub 风格配色，仅对暗色主题按高级阅读器方向优化。
- 暗色主题下使用深色顶部栏和文件树、暖灰大纲区、深色纸张式阅读区。
- 暗色主题下文件树当前项为金色左边线高亮，大纲当前项为青绿色左边线高亮。
- 暗色主题下优化 Markdown 正文标题、引用块和代码块排版，提升阅读层级和桌面阅读器质感。
- 修复暗色主题下 Vue scoped CSS 选择器错误编译导致大纲/文件树高亮不生效的问题，改为 CSS 变量控制主题样式。

### 工程
- i18n 文案转为类型安全：以 zh-CN 为 MessageSchema 源，en-US 用 `satisfies MessageSchema` 保证两套语言 key 一致。
- MarkdownView 渲染流程拆分：纯主题切换走 `refreshThemeRender` 仅强制 Mermaid 重绘，避免完整 DOM 重建。

## [0.1.1] - 2026-06-25

### 修复
- 修复 PDF 导出偶发 `Edge 执行完成但 PDF 未生成` 的问题：Edge headless 现在会最多重试 3 次，并为每次尝试使用独立临时 profile。
- 增强 PDF 导出的 Edge 稳定性参数，降低 Edge 首次启动、后台限速或 profile 初始化导致空输出的概率。
- PDF 导出失败时保留诊断 HTML，并返回每次尝试的 exit code / stdout / stderr，便于定位用户环境问题。
- 修复暗色主题下滚动条仍为白色的问题，滚动条现在跟随亮/暗主题切换为灰色/深色。
- 修复通过文件关联或命令行打开局域网共享（UNC）路径 Markdown 文件时，`\\?\UNC\...` 被错误裁剪为 `UNC\...`，导致读取失败的问题。
- 修复 UNC 路径转换为 `file://` URL 时的前缀处理，避免后续导出或资源路径处理踩同类问题。

### 工程
- 为 Windows 扩展路径前缀处理新增单元测试，覆盖本地盘路径、普通 UNC 路径和扩展 UNC 路径。

## [0.1.0] - 2026-06-24

首个公开版本，功能完整可用。

### 新增

#### 核心阅读
- Markdown 渲染（CommonMark + GFM）
- 代码语法高亮（highlight.js）
- 数学公式渲染（KaTeX 按需加载）
- 流程图 / 时序图（Mermaid 按需加载）
- 任务列表、脚注、Emoji、标题锚点
- 亮 / 暗主题切换

#### 导航
- 左侧文件树（递归扫描，过滤 .git/.node_modules）
- 右侧 TOC 大纲（滚动同步高亮）
- 三栏可拖拽分隔条，宽度持久化
- 内部链接 `[xxx](./y.md#z)` 跳转
- 图片相对路径自动解析（asset 协议）

#### 查找
- 当前文档查找（Ctrl+F，TreeWalker 遍历文本节点高亮）
- 跨文件全文搜索（Ctrl+Shift+F，Rust 后端）

#### 导出
- 导出 HTML（自包含单文件，图片/CSS 全内嵌）
- 导出 PDF（Edge headless，所见即所得，1-3 秒）
- 导出 DOCX（pandoc）
- 系统打印（Ctrl+P）

#### 系统集成
- 文件关联：`.md / .markdown / .mdx` 默认打开方式
- 单例运行：第二次打开会复用现有窗口
- 命令行参数：支持 `md-reader.exe <file>`
- 拖拽文件到窗口
- 文件变更监听自动刷新（notify-debouncer-mini，300ms 防抖）

#### 体验
- 阅读设置：字号 / 行高 / 页面宽度 / 字体
- 最近文件历史（localStorage，最多 20）
- 每文件独立的滚动位置记忆
- 启动恢复上次最后浏览的文件
- Edge 路径自动探测 + 手动指定持久化

### 工程
- TypeScript 严格模式
- ESLint flat config + Prettier
- Vite 代码分包（Mermaid/KaTeX/hljs 独立 chunk）
- 构建产物：md-reader.exe ~5.6 MB，MSI ~3.8 MB

### 已知限制
- DOCX 导出需要安装 pandoc
- PDF 导出依赖系统 Edge（Win10/11 自带）
- Mermaid 在 DOCX 中可能样式简化（pandoc 转换限制）

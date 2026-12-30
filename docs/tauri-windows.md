# FileKit 的 Windows 原生版

## 运行和试用

1. 安装版运行 `FileKit-3.0.1-Tauri-x64-setup.exe`；单文件便携版直接运行 `FileKit-3.0.1-Tauri-x64-portable.exe`；ZIP 版先完整解压，在装有 WebView2 Runtime 的 Windows x64 电脑上双击 `file-toolbox-tauri.exe`。
2. ZIP 与安装版需保留 EXE 同目录的 4 个 DLL 及 `assets/native` 和 `assets/ocr`。单文件便携版首次启动会按内置 SHA-256 清单原子释放至 `%LOCALAPPDATA%\FileToolbox\portable-runtime\<版本>-<摘要>\`（若设置了 `FILEKIT_PORTABLE_CACHE_DIR`，则隔离在其专属子目录 `filekit-portable-cache\` 内），并写入归属清单 `.filekit-portable-runtime.json`。再次启动直接复用校验通过的缓存；若单个原生库或模型缺失/损坏，仅按清单文件就地原子修复，保留目录内非程序生成的额外文件，且仅清理能证明归属、无额外文件且未在运行的旧版缓存目录。
3. 先用测试文件试用导入、缩略图、输出和撤销。需要复核扫描件时，单页测试或试扫前几页确认检测方式，再执行全量扫描，检查每段页码并确认导出。
4. 退出前等待写入结束。再次打开可恢复工作区和上次的扫描复核记录。恢复的输出目录需要重新确认，任务中心仅在用户选择续做后继续处理。

工作区、历史、方案及任务记录沿用 `%APPDATA%\FileToolbox`。本地缓存、便携运行目录、后台日志和更新文件使用 `%LOCALAPPDATA%\FileToolbox`。这些记录可能包含文件名、路径和文字片段。切换新旧版本前请先退出程序并备份数据目录，避免并发写入。解压到另一目录或切换单文件便携版仍使用同一账户的数据。

### 从旧版 Electron 2.7.1（File Toolbox）升级

1. 旧版 Electron 2.7.1（`File Toolbox`）安装于 `%LOCALAPPDATA%\Programs\File Toolbox` 并监听 `latest.yml`，新版 Tauri（`FileKit`）默认以系统级安装于 `C:\Program Files\FileKit` 并监听 `latest-tauri.yml`，两者更新渠道互相隔离，不会静默覆盖错误架构的安装包。
2. 旧版更新地址可能无法识别已迁移的仓库，请[手动下载 FileKit 3.0.1](https://github.com/LuneInk/file-toolbox/releases/tag/v3.0.1)。完全退出旧版 `File Toolbox`，备份 `%APPDATA%\FileToolbox` 后再运行新版安装包或便携版。ZIP 请解压到新目录。
3. 新版直接兼容并读取旧版 `%APPDATA%\FileToolbox` 中的历史记录（`history.json`）、工作台与扫描方案（`presets.json`）、任务记录与 v1 断点检查点（`tasks.json` / `tasks.events.jsonl`）、PDF 工作区（`workspaces/workbench.json`）以及扫描复核记录（`workspaces/scan.json`）。仅浏览器引擎本地存储（旧版 Chromium 的导航折叠偏好）在新版 WebView2 首次启动时恢复默认展开。
4. 确认新版工作正常后，可在 Windows「已安装的应用」中卸载旧版 `File Toolbox`。旧版卸载程序不会删除 `%APPDATA%\FileToolbox` 用户数据。

### 缺少运行组件时

| 现象 | 处理方法 |
| --- | --- |
| 启动时出现“FileKit 需要 WebView2” | 使用提示中的[微软官方下载页](https://developer.microsoft.com/microsoft-edge/webview2/#download-section)安装或修复运行时。离线电脑可提前准备 Evergreen x64 独立安装包。选“否”将退出 FileKit。 |
| 电脑没有单独安装 Visual C++ 运行库 | 直接使用完整的安装版或 ZIP 版。ONNX Runtime 会加载随程序提供的 `msvcp140.dll`、`msvcp140_1.dll`、`vcruntime140.dll` 和 `vcruntime140_1.dll`。 |
| 导入文件时提示离线 OCR 不可用 | 普通整理和拆分仍可使用。根据提示检查文件名，从原包重新解压或安装到新目录并重启。请勿从第三方 DLL 网站补文件。 |
| PDFium 丢失或校验失败 | PDF 打开和渲染受影响，普通文本文件改名仍可使用。关闭程序，恢复完整的同版文件夹。 |

### 扫描拆分

如果一份 PDF 有几千页，每隔几页才出现一次红章或二维码，建议用「自动识别」「任一命中」「智能」和 220 DPI，保留逐页检查。页数不固定或分隔页可能相邻时，把命中后跳过页数留在 0。启用跳页后，被跳过的页也不会生成复核提示。

1. 选择 PDF 后，先翻到有标记的页面。点击「测试单页」查看结果。绿色识别框标出命中位置，组合条件只命中一部分时会显示缺失项。
2. 固定位置的印章或二维码可直接点「框选位置」，在当前页划出范围，点「确定」后才会启用局部识别。按 Esc 取消会保留之前的设置。仅启用参考特征时会显示特征点。切换到下一份 PDF 会清除基于上一份原件的选区。
3. 任意页数的文档都可先「快速扫描」指定前 N 页，点击结果页码跳到对应原页，或点击「复制结果」复制完整报告。试扫覆盖全文且来源与识别参数均未变化时，可直接点击「直接复核」进入分段复核，无需重复扫描。程序会再次核对源文件和本次使用的外部参考。如果其中一份已变更，请在原件预览或参考与选区内重新读取，核对后再扫描。
4. 在复核页调整标记页归属，选择放入下一份开头、上一份末尾或不输出。调整归属与页数提醒无须重扫。可连续移除误报、补标、合并相邻分段并撤销。导出前请核对每份页码和总输出页数。
5. 在底部设置命名前缀、输出文件夹、结构优化和 OCR。点击确认导出才会写入文件。完成后可复制完整扫描报告、打开输出文件夹、返回复核或「拆分下一份 PDF」。程序保留本次的目录与前缀，重启后需再次确认目录。

**如何复核可疑页面**

- 「疑似页」集中显示未解出的二维码、疑似淡章或细小章、可能与印章混淆的矩形红框，以及接近阈值的印章或特征页。已读出内容但不符合关键词的二维码不会因此被列入。点击原因可跳到原文查看前后页，按需补标或取消标记。筛选和撤销都不会改变原文件。
- 如果每份页数大致固定，长文档会根据常见页数提示异常分段。可关闭自动提醒，或在「跳页与异常提醒」中手动设置阈值。提醒不会自动合并或切开分段。
- 二维码很小、模糊或残缺时，关闭「先定位二维码，再识别」做深度查找。预检未发现定位图案的页不会有二维码疑似提示。先用已知标记页比较两种设置。保留原件，确认分段后再导出。

**性能与恢复**

「智能」默认在识别当前页时渲染后续页面。「节能」使用单个识别线程。「高性能」最多使用 8 个识别线程。「智能」和「高性能」只在大批量任务遇到大面积红色区域时尝试 OpenCL。「自定义」允许分别控制多线程和 OpenCL，可将灰度转换与印章形态学运算交给 GPU。模式切换不会自动降低 DPI 或增加跳页数。详见[千页扫描实测](scan-performance.md)。

进度按原页序保存。中断后可在任务中心续做，最近尚未保存的页面会重新扫描。识别证据只包含页码、检测类型、位置框和疑似原因，复核记录不保存解出的二维码原文。

### 批量重命名

各页签的规则可以组合使用。右侧的“执行顺序”会列出所有生效规则，点击其中一项即可移除。切换页签会保留其他规则。“插入”和“自定义”使用同一个编号开关。

例如，给两个 PDF 设置统一名称“合同”，启用末位编号，初始值填 7，位数填 3，递增量填 2。预览应依次显示 `合同007.pdf` 和 `合同009.pdf`。只勾选需要修改的文件，确认预览后再执行。

留空输出目录会修改原文件名。若多个文件在同一目录指向同一名称，或目标已被占用，程序会在改名之前拦下该批次。选择输出目录后会生成副本，重名时使用独立文件名。撤销改名会恢复原名。撤销复制前会验证原件和副本的内容，原件已丢失或变化时保留副本。若某个文件已被外部修改或原路径被占用，先处理冲突，重试时只处理尚未撤销的文件。

### 检查更新

「设置 → 更新 → 启动时自动检查更新」默认开启，偏好保存在当前 Windows 账户的 WebView2 本地存储。正式构建在窗口启动约 5 秒后检查一次。提前点击手动检查不会再触发第二次请求。关闭后仍可手动检查，开发构建不发起启动检查。检查版本会连接 GitHub，不上传待处理的文件或识别内容。

发现新版后，点击带提示点的「设置」即可查看。安装版在校验清单与目标匹配时提供「立即下载」，下载结束后由用户确认重启安装。便携版、ZIP 版和无法确认安装包的情况提供「打开发布页」。网络异常时可重试或手动访问[发布页](https://github.com/LuneInk/file-toolbox/releases)。

更新器优先通过固定仓库编号读取 GitHub 最新正式版。若该接口不可用，会检查已配置的发布地址并仅提供手动更新。仓库路径改变后，即使读取到新地址，也需要在发布页手动下载安装。


在 `app` 执行 `npm run tauri:package:nsis`，将得到 `dist/tauri-nsis` 中的 `FileKit-<版本号>-Tauri-x64-setup.exe` 和 `latest-tauri.yml`。发布安装版时需将两者放在同一个对应版本的 GitHub Release 下。只有带有 `.file-toolbox-tauri-installed` 标记的安装版才支持应用内下载。若发布页只有 Electron 的 `latest.yml`、缺少匹配的安装包或清单不符，程序只提供手动更新入口。SHA-512 用于核对文件内容，不能替代发布者签名。

## 实现与故障隔离

| 模块 | 负责内容 |
| --- | --- |
| [Vue 3 界面](../app/renderer/src/platform/tauri-bridge.ts) | TypeScript 桥接 Tauri 命令和事件。原生拖入通过宿主授权后再交给当前工具。 |
| [Tauri 宿主](../app/src-tauri/src/main.rs) | 窗口、系统对话框、路径授权、工作区、更新和进程管理。 |
| [filekit-engine](../crates/filekit-engine) | 启动同一 EXE 的 `--engine-worker` 模式。主处理进程负责任务队列和记录写入。预览进程按需启动，处理来源检查、缩略图和参考预览。 |
| [filekit-security](../crates/filekit-security)、[filekit-core](../crates/filekit-core) | 核对文件句柄、输入身份和目标目录，检查资源预算，以临时文件提交输出。 |
| [filekit-rename](../crates/filekit-rename)、[filekit-storage](../crates/filekit-storage) | 重命名规则和撤销、工作区、历史、预设与可恢复的任务记录。 |
| [filekit-pdf](../crates/filekit-pdf) | PDFium 负责渲染和文本读取，lopdf 负责文档结构、组装、分卷和可搜索文字层。 |
| [filekit-vision](../crates/filekit-vision) | 印章、二维码、参考图特征匹配和分段，支持可选 OpenCL 加速。 |
| [filekit-ocr](../crates/filekit-ocr) | 通过 ONNX Runtime 加载 PP-OCRv4 检测和识别模型，生成文字与位置。 |
| [filekit-updater](../crates/filekit-updater) | 读取原生版更新清单，核对安装包并交由 Windows 安装。 |
| [filekit-portable](../crates/filekit-portable) | 静态链接 CRT 的 Windows 单文件便携引导器，校验清单并原子解压运行缓存，传递 `PORTABLE_EXECUTABLE_FILE` 供更新器识别便携版。 |

主进程与后台进程经私有标准输入输出管道传递任务。预览进程用 `FILE_TOOLBOX_PREVIEW_ENGINE=1` 区分，不能执行重命名或写入任务。智能命名可能读取 PDF 首页，因此重命名也在处理进程运行。历史、方案和任务日志由同一个进程维护。进程重启后，重命名的会话撤销令牌失效。

主任务最多同时运行 3 个、等待 50 个。暂停和取消在处理边界生效。读取旧记录时会核对原任务参数与输入文件身份，复用输出前还会核对路径、长度和 SHA-256。已变化的输出保留原样，重新生成的文件使用新名称。磁盘不足或日志损坏时，请保留原目录并查看任务中心提示。

## 开发环境

按 [README](../README.md) 安装工具链。在 `app` 目录执行以下命令。

~~~powershell
npm ci
npm run native:prepare
npm run tauri:dev
~~~

`native:prepare` 使用 Windows 自带的 `curl.exe` 和 `tar.exe`，校验 [11 项运行资源](../assets/runtime.sha256)，生成 `assets/native/NOTICE.dependencies.txt`。它从 [PDFium 8244](https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8244)、[ONNX Runtime 1.20.1](https://github.com/microsoft/onnxruntime/releases/tag/v1.20.1) 和 [RapidOCR v3.10.0](https://www.modelscope.cn/models/RapidAI/RapidOCR/files?Revision=v3.10.0) 获取文件。初次运行需要能访问软件源。已校验的文件会复用，终端用户进行识别时无需联网。若更新模型或动态库，应同时核对来源、许可证、下载摘要、文件摘要、运行时加载和两种包的资源清单。

构建脚本还会从 Visual Studio 的 `VC\Redist\MSVC\<版本>\x64\Microsoft.VC*.CRT` 读取上述四个文件，核对 x64 架构和 Microsoft 数字签名，将版本、摘要写入依赖说明。若未自动找到，可设置 `VCToolsRedistDir` 指向该版本的根目录。发布者应依据所用 Visual Studio 版本的许可核对[微软重分发清单](https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution)。仓库未提交这些 DLL。

开发模式使用 Vite 的 5173 端口。`npm run tauri:build:debug` 可生成内嵌界面的调试版。`npm run build` 输出到仓库根目录的 `target/release`，程序和资源应一同运行。

## 打包和验证

~~~powershell
npm run typecheck
npm run test:renderer
npm test
cargo test --locked --workspace
npm run tauri:package:zip
npm run tauri:package:portable
npm run tauri:engine:smoke
npm run test:native:recovery
npm run test:native:runtime
npm run test:native:ui
npm run test:native:updates
npm run tauri:package:nsis
~~~

- ZIP、单文件便携 EXE 和 NSIS 都会在临时目录解包或提取，逐一核对 EXE、原生库、模型和第三方说明，并在收窄的系统路径下实际运行处理任务。单文件便携 EXE 还会额外校验无外部 VC++ CRT 导入、过期缓存清理与单字节篡改自愈。安装包测试不会安装程序。安装、卸载、升级和系统重启仍须在独立 Windows 环境验收。
- 真实窗口测试会启动程序并操作系统文件选择框。请先关闭其他 FileKit 窗口。脚本在临时目录使用合成样本，隔离应用数据和 WebView2 用户目录。设置 `FILEKIT_EVIDENCE` 可指定截图保存目录。
- 若要手动操作系统对话框，可在测试终端设置 `$env:FILEKIT_INTERACTIVE = '1'`，按终端的 `SELECT` 提示选择指定样本或目录，看到 `CLOSE` 后关闭测试窗口。脚本会核对原生对话框实际返回的路径。模拟缺少 WebView2 时，按 `DISMISS` 提示选择“否”。结束后可用 `Remove-Item Env:FILEKIT_INTERACTIVE` 恢复默认模式。
- `test:native:runtime` 在隔离副本中逐个模拟 6 个 DLL 丢失、OCR 模型损坏和 WebView2 不可用，验证普通功能是否保留，并在恢复组件后实际执行 OCR。它不会卸载运行库、修改系统设置或打开下载链接。
- `test:native:updates` 使用同一个临时配置连续启动三次，检查自动查询、关闭后重启、手动检查和重新开启。设置 `$env:FILEKIT_REQUIRE_ONLINE = '1'` 可要求 GitHub 在线响应。默认也接受网络不可用时显示手动下载入口。测试不会下载安装包。
- `FILEKIT_REQUIRE_OPENCL=1` 仅用于有可用设备的硬件验证。日常使用不要求专用显卡。
- [独立 PDF 校验](../scripts/qa) 使用单独的 Python 测试环境，按[复测说明](native-migration.md#复测方法)运行。生产程序和构建脚本不加载这些工具。
- [Windows 验收工作流](../.github/workflows/release-acceptance.yml) 支持手动在 GitHub 托管的临时 Windows 环境执行安装与卸载。提供较早的 FileKit 原生版标签和安装包 SHA-256 后可额外验证升级。工作流不会发布版本。

## 使用限制

扫描拆分允许单份 PDF 最大 1 GiB、10,000 页，包括单文件检查、缩略图和复核分段导出。大文件需要足够的可用内存，导出时还需要加载原 PDF 结构。普通 PDF 操作和多来源工作台仍按每份 200 MiB、10,000 页限制，单张来源图片最多 15 MiB。工作台每批最多 3,000 个来源、总计 100,000 页。普通拆分和重命名每批最多 5,000 个文件。若要把输出再次用于普通 PDF 操作，请核对每卷不超过 200 MiB。按大小拆分按平均页大小估算，图片较多的卷可能超出目标。

OCR 和标记检测结果请人工复核。结构化导出时会尽量保留链接、表单、书签和批注。扫描图片压缩会把页面栅格化，交互式内容会丢失。涉及数字签名、动态表单或复杂交互的文档应保留原件并单独验收。

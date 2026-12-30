# 文件处理工具箱 FileKit

FileKit 面向 Windows x64，提供 PDF 页面整理、扫描件分册、离线中英文 OCR 和批量重命名。文件在本机处理。

![Platform](https://img.shields.io/badge/platform-Windows%20x64-2f80ed?style=flat-square)
![Desktop](https://img.shields.io/badge/desktop-Tauri%202%20%2B%20Vue%203-42b883?style=flat-square)
![Engine](https://img.shields.io/badge/engine-Rust-b34b23?style=flat-square)
![License](https://img.shields.io/badge/license-MIT-green?style=flat-square)

> [!IMPORTANT]
> **从 File Toolbox 2.x 升级到 FileKit 3.0**
> 仓库已迁至 LuneInk。旧版点「检查更新」可能报错，请[手动下载新版](https://github.com/LuneInk/file-toolbox/releases/tag/v3.0.1)。先退出旧版并备份 `%APPDATA%\FileToolbox`，再运行新版。确认历史记录、方案和未完成任务正常后，再决定是否卸载旧版。请勿同时运行两个版本。

**[下载 FileKit 3.0.1](https://github.com/LuneInk/file-toolbox/releases/tag/v3.0.1)** · [全部版本](https://github.com/LuneInk/file-toolbox/releases) · [使用与开发](docs/tauri-windows.md) · [迁移验收](docs/native-migration.md) · [反馈问题](https://github.com/LuneInk/file-toolbox/issues)

## 选择 Windows x64 版本

| 下载 | 适用场景 |
| --- | --- |
| [安装版](https://github.com/LuneInk/file-toolbox/releases/download/v3.0.1/FileKit-3.0.1-Tauri-x64-setup.exe) | 推荐日常使用，支持应用内下载更新。安装需要管理员权限，缺少 WebView2 时会尝试联网补装。 |
| [单文件便携版](https://github.com/LuneInk/file-toolbox/releases/download/v3.0.1/FileKit-3.0.1-Tauri-x64-portable.exe) | 无需安装，双击运行。首次启动会校验并解压运行组件到当前账户的本地缓存。 |
| [ZIP 版](https://github.com/LuneInk/file-toolbox/releases/download/v3.0.1/FileKit-3.0.1-Tauri-x64.zip) | 完整解压到新目录，双击 `file-toolbox-tauri.exe`。 |

默认启动后自动检查正式版，只在发现新版时提醒。可在「设置 → 更新」关闭，也可随时手动检查。仅安装版支持在应用内下载，下载和安装均须手动确认。便携版和 ZIP 版会引导你打开发布页。

使用 ZIP 版和单文件便携版的电脑需要 [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/#download-section)。三种包都带有 PDFium、ONNX Runtime、所需的 4 个微软 C++ 运行库文件和离线识别模型。ZIP 与安装版请保留 EXE 旁的 DLL 和 `assets` 文件夹；单文件便携版会在启动时逐项核对运行缓存并按文件就地自愈，同时保护非程序生成的额外文件与目录。用户无须安装 Python、Node.js 或 Rust。安装版通过“设置 → 更新”读取原生版清单，单文件便携版与 ZIP 版手动更新。请先退出旧版，备份 `%APPDATA%\FileToolbox` 后再切换版本。

## 功能特性

### PDF 工作台

- 导入多份 PDF 或图片，按缩略图选择、拖动排序、旋转、删除和提取页面，也可撤销与重做。
- 工作区支持最多 3000 份文件 / 100000 页，分批导入、可中途停止。只加载当前组缩略图，失败文件单独报告。迁移阶段的测量见 [原生版验收](docs/native-migration.md)。
- 支持正反面交错合并、背面逆序。页数不一致时保留多出的页面并提示。
- 空白检测只标记候选页，检查后手动删除。不会自动删除疑似空白页。
- 页面导出 PNG/JPEG、提取 PDF 内嵌原始图像、多图片合并为 PDF。
- 支持按 `1-5,8,12-20`、奇偶页或反选批量选页，按目标位置稳定移动，并可撤销。
- 输出结果可打开、定位和复制路径。部分失败或取消保留完整输出，文件列表分页显示。
- 提供保留文字的结构优化，以及清晰、均衡、体积优先三档图片压缩。只有完整且范围一致的 PDF 输出才显示体积变化比例。
- 离线中英文 OCR 为扫描件增加可搜索文字层，保留原页面外观。带数字标题或页码的扫描件也能识别图片正文。
- OCR 可逐页查看、复制预览（前 20 页，每页最多 4000 字），默认同时保存完整 UTF-8 TXT，并可另存导出。预览截断会明确提示。
- 工作台与扫描参数方案独立保存，重启后可复用。输出前会核对源文件内容是否与预览一致。
- 工作区自动保存并恢复页序、旋转和设置，缺失或变化的原文件可重新定位。扫描复核的标记与合并分段也会保留。
- 来源按文件夹分组，可搜索文件名、筛选单份来源，并按工作区页码或原文档页码定位。
- 支持单文件、按来源或按页数分卷输出，大型任务会检查内存与可用磁盘空间。预览由独立引擎处理。
- 输出生成新文件，同名自动编号。中途取消或失败时列出已完成的输出。

旧版功能基准见 [基础功能验收](docs/acceptance-2026-10-05.md) 、[2.7.0 发布核验](docs/release-2.7.0.md) 和 [2.7.1 修复核验](docs/release-2.7.1.md)。

### 任务中心

- 集中查看后台任务、处理进度和输出结果，支持暂停、继续、取消以及手动续做失败或中断的任务。
- 暂停在安全的处理边界生效，当前页面的原生识别调用结束后响应。取消时保留已完成文件。
- 重启不会自动运行上次任务。续做前会重新验证输入和输出，复用已完成的输出单元。重命名操作沿用原有撤销流程。
- 工作区恢复不保存撤销栈。恢复的输出目录需要重新选择确认后再用于新的导出。

### 批量重命名

- 支持智能识别（PDF 优先元数据标题并回退正文首行、支持传统 8 位与 20 位数电发票号码/代码/日期）、查找替换、插入字符、删除/保留、自定义规则等重命名方式。
- 可在「执行顺序」中前移、后移或移除规则。文件排序和规则变化后重新预览，执行前可检查冲突、空名称和重复名称。
- 支持原地改名或输出为副本。撤销复制时会核对原件和副本，原件丢失或内容变化时保留副本。
- 支持自然排序，处理中英文混排、数字序号等文件名更直观。

### PDF 普通拆分

- 支持按页数、估算文件大小、页码范围、书签等方式拆分 PDF。
- 支持指定输出目录，也可默认输出到源文件所在目录。
- 导入后自动生成预览。可核对每份的文件名和页码范围，拆分后可直接打开输出文件夹。
- 输出文件会自动处理重名，避免覆盖已有文件或同批次产物冲突。

### PDF 扫描拆分

- 自动识别默认逐页查找红色印章或二维码，也可单用其中一种或按参考图匹配特征。单份扫描 PDF 支持至多 1 GiB、10,000 页，受可用内存限制。
- 可用外部图像作参考，也可在原件任意一页直接框选印章或二维码的位置。只有启用参考特征时才显示特征点。
- 支持二维码不解码内容，仅识别二维码区域作为拆分标记。
- 支持命中后跳过指定页数、DPI 兜底重试和阶段耗时统计。
- 复核页可单看未解出的二维码、接近判定阈值的印章和特征页，点击原因能定位到原文。疑似页提示本身不会改变分段。淡章、破损印章和模糊二维码仍建议人工复核。
- 自动模式可选择参与的检测器。特征匹配默认执行数量、比例、覆盖范围和几何校验。
- 可单页测试并查看命中位置；任意页数均可快速扫描前 N 页并一键复制完整扫描报告，覆盖全文的有效试扫可直接复核。
- 在复核页切换标记页归属、补标或移除标记、合并和撤销。目录、前缀和 OCR 在导出前统一确认。[操作步骤](docs/tauri-windows.md#扫描拆分)
- 未发现标记页时明确提示，允许补充标记或手动确认导出整份文档。扫描本身不写入文件。超长分段检查仅提示疑似漏检。
- 复核输出可选结构优化与中英文 OCR。切换源文件或识别参数后需要重新扫描，避免使用过期结果。
- DPI 兜底次数可设置为 0–2 次（自动模式最多 1 次），仅对二维码候选或已读到二维码但关键词未匹配的页面重试。增强图按需生成。
- 写入失败会保留并列出已生成文件、失败分段和待处理分段。扫描与写入分别显示进度。
- 提供智能、节能、高性能、自定义四种扫描模式。最多使用 8 个识别线程，支持 OpenCL 灰度转换与印章形态学处理。没有可用设备时回退到 CPU。[千页扫描实测与复现方法](docs/scan-performance.md)

### 历史日志与设置

- 设置页提供操作历史日志，支持级别、来源和关键词筛选。
- 日志级别支持颜色标识，日志来源使用与左侧功能导航一致的图标。
- 支持自动刷新、手动刷新、清空历史、导出 TXT 和导出 JSON。
- 支持打开数据目录，便于定位本地历史记录和诊断文件。

## 从源码运行

准备 Windows x64、Visual Studio C++ 构建工具、Windows SDK、WebView2 Runtime、Rust MSVC 1.97 或更新版本，以及 Node.js 20.19.x 或 22.12 以上。在仓库根目录执行以下 PowerShell 命令。

```powershell
Set-Location app
npm ci
npm run dev
```

首次启动会下载并校验固定版本的原生库和识别模型。后续也可以从根目录运行 `start-toolbox.cmd`。前端和 Tauri 宿主分别位于 `app/renderer`、`app/src-tauri`，处理逻辑位于 `crates`。原生构建使用根目录的 Cargo 工作区和唯一的 `Cargo.lock`。

## 验证和打包

以下命令从 `app` 目录运行。启动界面验收前先正常关闭其他 FileKit 窗口。

```powershell
npm run native:prepare
npm run typecheck
npm run test:renderer
npm test
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
npm run package:zip
npm run package:portable
npm run test:native:recovery
npm run test:native:runtime
node ../scripts/test_legacy_migration.cjs
npm run test:native:ui
npm run package:nsis
```

`npm run build` 仅生成原生程序和资源。独立的 PDF 内容核对与大样本验证在 [scripts/qa](scripts/qa)，可按[复测说明](docs/native-migration.md#复测方法)选用。`package:zip`、`package:portable` 和 `package:nsis` 会解包或提取并逐项核对载荷，运行离线处理测试并生成 SHA-256 校验文件。它们不执行发布。原生运行与构建链均不依赖 Python 或 PyInstaller。

## 目录与兼容性

- [crates](crates) 存放 Rust 文件处理、图像识别、存储、权限、任务调度和更新模块。
- [app/src-tauri](app/src-tauri) 管理 Windows 窗口、系统对话框、工作区和后台进程。[renderer](app/renderer) 负责 Vue 界面。
- [assets/runtime.sha256](assets/runtime.sha256) 固定运行资源的摘要。[scripts](scripts) 提供依赖准备、封装验证和可选的独立验收工具。
- 旧版 Python 引擎和 Electron 宿主已移除。Windows 运行依赖、打包与升级检查见[原生版说明](docs/tauri-windows.md)。

## 许可证

项目代码使用 [MIT 许可证](https://spdx.org/licenses/MIT.html)。随包提供的第三方库、模型及词表遵循各自的许可。对应说明位于 `assets/native` 与 `assets/ocr`。

# FileKit 原生迁移验收记录

> 下文记录的是开发阶段 2.7.1 原生候选包的历史测试。对外发布的 2.7.1 仍为 Electron 版。当前 FileKit 原生正式版请参阅 [3.0.1 发布说明](https://github.com/LuneInk/file-toolbox/releases/tag/v3.0.1)。

2026 年 12 月 30 日，本地 Windows x64 环境。使用 Rust 1.101、Node.js 26.15.1、Tauri 2 和 Vue 3。以下记录对应本次本地构建。[运行与修复指南](tauri-windows.md) · [原始测量值](benchmarks/2026-12-30-rust.json)

## 迁移结果

原生版使用根目录的 Cargo 工作区，包含 10 个业务/引导 crate（含静态链接 CRT 的单文件便携引导器 `filekit-portable`）和 Tauri 宿主。用户不需要安装 Python、Rust 或 Node.js。旧 Electron 主进程、预加载脚本、Python 处理引擎和旧打包链均已移除。仅 [scripts/qa](../scripts/qa) 中的独立校验脚本使用 Python。

- 宿主管理窗口、文件选择和路径授权、工作区、更新及后台进程。Vue 沿用原有任务调用与事件接口。
- 同一 EXE 的 `--engine-worker` 模式处理计算、队列和持久化。预览时按需启动另一个带 `FILE_TOOLBOX_PREVIEW_ENGINE=1` 的只读进程。预览与长任务互不排队。
- 智能重命名可能调用 PDFium 提取首页文字，因此重命名也交给处理进程。这样可以隔离原生库故障，并让历史、方案和任务日志保持单一写入方。
- PDFium 8244 负责渲染，lopdf 处理 PDF 结构。ONNX Runtime 1.20.1 在本地运行 PP-OCRv4，离线模型和字典随包分发。印章、二维码和特征图检测均已接入 Rust。

## 三种 Windows 包

| 产物 | 旧 Tauri + Python | 新 Tauri + Rust | 缩小 |
| --- | ---: | ---: | ---: |
| ZIP | 93.15 MiB | 29.74 MiB | 68.1% |
| 单文件便携版 EXE | —（旧版仅 Electron 提供） | 30.84 MiB | — |
| NSIS 安装包 | 92.41 MiB | 25.05 MiB | 72.9% |

ZIP 解压后共 17 个文件，包括一个 EXE、[11 项固定版本资源](../assets/runtime.sha256)、一份生成的第三方依赖说明，以及 4 个经微软签名校验的 x64 C++ 运行库文件。单文件便携版由静态链接 CRT 的纯 Rust 引导器（无外部 VC++ DLL 导入）与尾部 `FKPORT01` 校验载荷组成，启动时原子释放并逐项核对这 17 个文件，写入 `.filekit-portable-runtime.json` 归属清单并就地自愈。NSIS 解包后也核对了这 17 个程序文件，比较 EXE 时只允许 Tauri 的三字节安装类型标记从 `UNK` 变为 `NSS`。在解包/提取目录运行处理任务，并限制子进程的 PATH，核对 PDFium、ONNX Runtime 和 4 个 C++ DLL 的实际加载位置。

| 文件 | 字节 | SHA-256 |
| --- | ---: | --- |
| `FileKit-2.7.1-Tauri-x64.zip` | 31,187,436 | `69a0ff2bbc57eb40725605d5bd9450f228b3db6c41586dbc977efacfffb55028` |
| `FileKit-2.7.1-Tauri-x64-portable.exe` | 32,336,496 | `b4a52f8bb1192e04c04735c2ea39b49afac07090ef870734c8031a6c3633f62c` |
| `FileKit-2.7.1-Tauri-x64-setup.exe` | 26,270,056 | `a8ddd92cde0b7244ce13b0092f072c59cf13fbec2d390d6b9b69e565a61ec246` |

已核对三个 SHA-256 文件和更新清单中的版本、安装包名称、大小及 SHA-512。应用和安装包未做发布者签名，未发布。版本号沿用 2.7.1。上述摘要只适用于此次构建。

## 缺少运行组件时

| 场景 | 验收结果 |
| --- | --- |
| 电脑没有额外安装 Visual C++ 运行库 | 完整包自带所需的 4 个 DLL。核对 EXE、PDFium 和 ONNX Runtime 的依赖表，只有 ONNX Runtime 直接需要这 4 个文件。已验证实际进程从程序目录加载，未卸载系统组件。 |
| 随包 DLL 缺失 | 在独立副本中，逐个模拟 4 个 C++ DLL 和 `onnxruntime.dll` 缺失。每次都指出缺失文件，拒绝 OCR 请求，普通 PDF 拆分仍能完成。其中 `msvcp140_1.dll` 缺失时还通过真实界面检查了修复提示、禁用 OCR 导出、切换回普通整理并完成导出。 |
| 缺少 `pdfium.dll` | PDF 导入失败，错误说明指出缺失文件和修复方法。同一进程中，普通文本文件的复制改名和撤销仍能完成。 |
| OCR 检测模型损坏 | 受损副本中，普通拆分成功。强制请求 OCR 返回修复提示，没有留下不完整的 OCR 输出。 |
| 修复后重启处理进程 | 恢复原文件后，中文扫描件重新生成可搜索 PDF 和 TXT，文字中包含预期中文与编号。 |
| WebView2 不可用 | 通过隔离的空运行时目录模拟。启动时出现 Windows 原生提示，可前往微软官方下载页。实测单击“否”会退出且不会打开浏览器。安装版配置了缺失时联网补装。 |

丢失随包文件时，请从同版完整包恢复并重启。WebView2 是显示界面的前提，离线机器可预先准备[微软独立安装包](https://developer.microsoft.com/microsoft-edge/webview2/#download-section)。

## 功能验收

本轮直接运行 ZIP 中解出的 EXE，解压的 17 个文件与构建目录逐个比对一致。WebView2 主流程通过 8 组检查，覆盖 11 次原生文件或目录选择和两次正常关闭。故障模拟在单独的程序副本上通过 10 组检查。两套脚本均以 0 退出。安装包完成解包与离线处理测试，未在本机安装。

| 检查 | 结果 |
| --- | --- |
| Cargo 工作区 | 格式检查、Clippy 严格检查和 141 项锁定测试通过（含单文件便携防误删/过期临时目录归属清理/并发/目录联接测试、PDF 嵌套/内联图片与异形同字节去重续做测试、20 位连续与分组发票/日历校验/标题首行回退测试、旧版 2.7.1 隔离迁移测试）。 |
| Vue 和跨端代码 | TypeScript 类型检查、83 项 Vue 测试和 97 项 Node 测试通过。 |
| 旧版 2.7.1 数据迁移 | [test_legacy_migration.cjs](../scripts/test_legacy_migration.cjs) 在隔离目录验证读取旧版历史、预设、任务记录及 v1 断点续做，未修改已完成文件与时间戳。 |
| [引擎协议](../scripts/smoke_native.cjs) | 授权拒绝、连续预览、过期签名、普通拆分页码校验、中文 OCR、方案、任务和历史通过。原件丢失、原件被修改或副本被同内容的新文件替换时，撤销不会删除文件。恢复原始文件后重试成功。 |
| [WebView2 窗口](../app/tests/native-webview.cjs) | 在隔离的临时用户目录通过原生文件选择框导入。核对主题、导航、空白页、移动、旋转、删除、撤销与重做、导出、普通拆分生成 3 份、中文原地改名及撤销、任务中心、设置、正常关闭与恢复、OCR 导出 PDF 和 TXT、方案保存、应用与删除。 |
| [扫描与复核](../app/renderer/src/components/panels/ScanSplitPanel.vue) | 从第 3 页框选，取消后原设置不变。确认后识别、筛选、补标、合并和撤销，导出 3 份。下一份 36 页文档试扫前 6 页，命中 3 页。试扫全文命中 18 页，直接进入复核。更改外部参考的一个字节会阻止复用结果，切换到原件页时只显示一处详细错误和一个“查看参考”按钮，点它能回到参考页。重启恢复 18 份分段和命名前缀。 |
| [中断与恢复](../scripts/test_native_recovery.cjs) | 并发暂停、继续、排队和取消通过。强制中断后续做，保留未变化的文件和时间戳。同尺寸内容被改动时保留外部修改，另存受影响的输出。拒绝已替换的目标目录和缺失输入。72 页扫描中断后恢复，36 个标记与识别框通过核对。 |
| [故障处理](../scripts/test_native_runtime.cjs) | 在独立副本中验证上述缺失组件场景，未改动系统运行库或用户安装目录。 |
| [文档抽检](../scripts/qa/formats.py) | 11 份图片共 22 页，核对页序、尺寸和颜色，覆盖多帧图、旋转、CMYK 和透明灰度图。核对中文书签、链接重定位、表单、批注、元数据与逆序交错。8 页混合扫描件分别命中 5 页（印章或二维码）和 2 页（印章与二维码同时出现），再按三种分段方法逐一检查 12 份导出文件和未变更的源文件。 |
| [独立读取](../scripts/qa/oracle.py) | 15 项协议与文件检查通过。另用 PyMuPDF 核对混合 OCR 样本的原标题、可搜索中文和编号，逐页比较渲染像素。扫码覆盖区域限定、仅判断二维码存在、命中跳页和重试上限。 |

本次使用本机 Windows 与合成文件。实际安装、升级、卸载、缺少 WebView2 时的联网补装和系统重启仍需在独立 Windows 环境验收。[手动验收工作流](../.github/workflows/release-acceptance.yml)提供独立安装与可选升级检查。复杂表单、带数字签名的文档、污损印章和低质量二维码仍应按实际文档人工抽检。

## 同机性能对比

同一批合成样本包含 3,000 份 PDF，共 9,000 页，1,071,199,940 字节，其中 1,000 份包含扫描图。旧 Python 引擎数据取自迁移前留存的记录。Rust 调整前后两列记录了改用同一文件句柄校验前后的运行结果。最后一列是清理重复按钮后的本地包。每列各取一次完整流程，受缓存、磁盘和系统负载影响，不代表稳定提升幅度。

| 操作 | 旧 Python 基准 | Rust 调整前 | Rust 调整后 | 最终包 |
| --- | ---: | ---: | ---: | ---: |
| 进程就绪 | 0.331 秒 | 0.037 秒 | 0.039 秒 | 0.060 秒 |
| 读取全部来源 | 2.415 秒 | 3.065 秒 | 1.631 秒 | 1.595 秒 |
| 预览末页 | 0.028 秒 | 0.033 秒 | 0.019 秒 | 0.019 秒 |
| 合并为 3 卷，每卷 3,000 页 | 11.996 秒 | 8.284 秒 | 5.385 秒 | 5.733 秒 |
| 6 页印章检测与拆分 | 0.255 秒 | 0.080 秒 | 0.080 秒 | 0.085 秒 |
| 改名 10,000 份文件，分两批 | 16.436 秒 | 19.405 秒 | 15.547 秒 | 21.335 秒 |
| 撤销这两批改名 | 9.488 秒 | 7.769 秒 | 6.934 秒 | 32.277 秒 |

实测分卷合并完成时，处理进程的峰值工作集为 392.9 MiB。此值由 Windows GetProcessMemoryInfo 记录，累计范围从进程启动到该步骤结束，未计入界面进程与系统缓存。脚本使用 PyMuPDF 逐卷打开输出，检查是否需要修复、总页数、首中尾页文本与抽样图像。改名和撤销后另行核对路径及文件内容。文件验证用时单独统计。

同一最终包再单独跑一次 10,000 份文件的改名与撤销，耗时分别为 13.188 秒和 12.746 秒。两次均逐个核对了恢复后的路径和内容。完整流程中撤销耗时较长，单独复测未复现同等延迟，原因未确定。测量文件中的 `accepted.rename_only_recheck` 保留了本次单项复测结果。

### 单卷 9,000 页

旧引擎受预检预算限制，未执行单卷合并。本次 Rust 构建耗时 5.430 秒，处理进程峰值 1,109.5 MiB，输出 1,069,871,875 字节的单份 PDF，独立读取校验通过。此前其他构建的记录保存在[测量文件](benchmarks/2026-12-30-rust.json)中，当前两组结果位于 `accepted`。

该输出超过单份 PDF 的 200 MiB 导入上限。相近密度的文件如需再次处理，可在首次导出时先按每卷 1,000 页试做，检查每卷实际大小。本批样本即使按每卷 3,000 页划分仍会超限。

## 复测方法

按[构建与打包步骤](tauri-windows.md#打包和验证)生成 release EXE。以下命令在仓库根目录执行。Python 仅用于独立比对与生成合成样本。样本目录须为空或只包含同一批测试数据，生成器会复用同名文件。请预留数 GiB 磁盘空间。本轮独立校验使用 Python 3.14.11、PyMuPDF 1.28.2、NumPy 2.6.0、Pillow 12.3.0 和 zxing-cpp 3.2.3。

~~~powershell
python -m venv .venv
$qa = ".\.venv\Scripts\python.exe"
& $qa -m pip install -r scripts/qa/requirements.txt
& $qa -m scripts.qa.oracle target/release/file-toolbox-tauri.exe
& $qa -m scripts.qa.formats target/release/file-toolbox-tauri.exe
& $qa -m scripts.qa.samples
& $qa -m scripts.qa.scale acceptance-samples/scale-inputs --report acceptance-samples/volumes.json
& $qa -m scripts.qa.scale acceptance-samples/scale-inputs --chunk-pages 0 --rename 0 --skip-scan --report acceptance-samples/single.json
& $qa -m scripts.qa.scale acceptance-samples/scale-inputs --count 0 --skip-scan --report acceptance-samples/rename-only.json
~~~

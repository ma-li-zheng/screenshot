# Screenshot 截图工具

Windows x64 桌面截图软件：快捷键截图、批注、钉在屏幕、离线文字识别（PaddleOCR）、翻译、长截图、录屏。

## 使用

| 操作 | 方式 |
|---|---|
| 截图 | `Alt+Shift+A`，或左键单击托盘图标 |
| 把剪贴板图片钉到屏幕 | `Alt+Shift+P` |
| 录屏（录制中再按一次停止） | `Alt+Shift+R` |
| 切换录屏批注（录制中生效） | `Alt+Shift+B`，可在「设置 → 快捷键」修改 |
| 设置 | 右键托盘图标 → 设置 |

**截图时**

- 鼠标悬停会自动识别窗口，单击直接选中；按住拖拽则是自由选区
- 放大镜显示坐标和颜色，按 `C` 复制颜色值
- 选区可以拖动，8 个控制点可以调整大小，方向键微调（按住 Shift 每次 10 像素）
- 右键：有选区时重新选，没有选区时退出；`Esc` 退出
- `Enter`、双击选区或 `Ctrl+C`：完成并复制到剪贴板
- `Ctrl+S` 或点击「保存」：保存后可在桌面或文件夹粘贴截图文件，也可以在聊天窗口或文档中粘贴图片
- 批注：矩形、椭圆、箭头、直线、画笔、荧光笔、文字、马赛克、模糊、序号
  - `B` 切换批注，`P` 选画笔。图形和其他工具的快捷键显示在按钮提示里
  - 画好的批注单击可以选中，然后拖动；`Delete` 删除
  - `Ctrl+Z` 撤销，`Ctrl+Y` 重做
  - 按住 Shift 画正方形、正圆，或把直线/箭头限制在 45° 方向

**贴图窗口**

- 拖动移动；滚轮缩放；`Ctrl+滚轮` 调透明度
- 双击或 `Esc` 关闭
- 右键菜单：复制、另存为、透明度、恢复原始大小、关闭全部贴图

**长截图**

- 选区后点工具栏的「长截图」，然后在选区内滚动鼠标滚轮，或点「自动滚动」
- 点「完成」后打开长图窗口，可以继续批注、复制、保存、钉图、OCR

**录屏**

- `Alt+Shift+R`（或托盘菜单的「录屏」）后选择区域、窗口或整块屏幕，再点「录制 MP4」或「录制 GIF」
- 控制条：录制时长、暂停/继续、系统声音和麦克风静音、停止、放弃
- 录制 MP4 或 GIF 时，按 `Alt+Shift+B` 可随时进入或退出批注。控制条或批注层有焦点时，也可以按 `B` 切换。`P` 画笔、`A` 箭头、`R` 矩形、`E` 椭圆、`L` 直线、`H` 荧光笔、`T` 文字、`N` 序号。支持 `Ctrl+Z` 撤销、`Ctrl+Y` 重做和清空。按 `Esc` 也可退出批注，已有标注会继续显示
- 视频以 MP4 保存到设置里的保存目录。录制完成后会打开预览窗口，可复制文件（可直接粘贴到聊天窗口）、打开文件夹、另存为或转为 GIF
- 截图工具栏也可启用两种录制。「录制 GIF」直接生成循环动图，帧率约为每秒 10 帧，长边不超过 640 像素。停止后可预览、复制或另存为
- 设置里可调帧率（15/30/60）、画质、是否录鼠标、默认录哪些声音
- 在「设置 → 录屏」开启「后台录制」并保存设置。选区后开始录制，录制状态显示在托盘，边框和控制条会隐藏。按录屏批注快捷键直接进入批注，也可从托盘菜单打开「录屏批注工具」。再次按录屏快捷键或点托盘菜单的「停止录屏」，保存 MP4 后会打开预览窗口

**提取文字与翻译**

- 选区后点工具栏的「提取文字」，先显示识别结果；需要时再点窗口里的「翻译」
- 翻译使用在线 API：腾讯云、百度、Azure（都有每月免费额度），或 OpenAI 兼容接口（DeepSeek、通义千问、本机 Ollama 等）
- 在设置里选择服务并填写密钥；免费额度的服务会在本地统计每月用量，默认用到 95% 就暂停翻译

## 命令行截图

在文章目录打开 PowerShell，从默认安装目录运行：

```powershell
& "$env:LOCALAPPDATA\Screenshot\screenshot-cli.exe" capture --output '.\assets\settings.png'
```

如果安装时选了其他目录，请替换为实际的 `screenshot-cli.exe` 路径。

命令会打开截图界面。可以拖拽选择区域，也可以单击选中窗口，再按需批注。按 Enter 或点击「保存」后，命令会创建缺少的目录、写入 PNG、将截图文件和图片复制到剪贴板，并在标准输出打印一行绝对路径，供写作助手插图。相对输出路径以命令的工作目录为准，已有文件会保留。

退出码为 `0` 表示保存成功，`2` 表示按 Esc 或点击取消，`1` 表示失败。取消和失败的说明写入标准错误。截图界面最多等待确认 5 分钟。

## 开发

开发环境：Node 20+、Rust stable（MSVC）、VS 2022 C++ 生成工具。

```bash
npm install
npm run tauri dev      # 开发运行
npm run tauri build    # 打包，产物在 src-tauri/target/release/bundle/nsis/
```

测试：

```bash
cd src-tauri
cargo test --lib -- --include-ignored   # 包括 OCR 识别测试和长截图拼接测试
```

## 目录

```
src/                 前端（React + TS + Konva）
  views/             各窗口：截图遮罩、贴图、OCR/翻译、长图、长截图控制条、设置
  editor/            批注编辑器：图形、绘制逻辑、工具栏、导出
src-tauri/src/       Rust 后端
  capture.rs         多屏截取、遮罩窗口
  win32.rs           枚举窗口、模拟滚轮、排除截屏
  stitch.rs          长截图拼接算法
  scroll.rs          长截图采集
  record.rs          录屏：Windows Graphics Capture 采集 + WASAPI 声音 + Media Foundation 编码
  ocr.rs             PaddleOCR 检测 + 识别
  translate.rs       腾讯云 / 百度 / Azure / OpenAI 兼容接口翻译
src-tauri/resources/
  ocr/               PP-OCRv5 mobile 模型（det.onnx / rec.onnx / dict.txt）
  runtime/           随安装包分发的 CPU 版 ONNX Runtime 和 VC++ 运行库
scripts/             测试辅助脚本（截屏、模拟键鼠）
```

模型来源：PaddlePaddle 官方 Hugging Face 仓库 `PaddlePaddle/PP-OCRv5_mobile_det_onnx`、`PaddlePaddle/PP-OCRv5_mobile_rec_onnx`（Apache-2.0）。

OCR 运行库来自 [Microsoft.ML.OnnxRuntime 1.31.0](https://www.nuget.org/packages/Microsoft.ML.OnnxRuntime/1.31.0) 的 `runtimes/win-x64/native/onnxruntime.dll`，首次识别时加载。对应的许可证和第三方声明同运行库一起分发。

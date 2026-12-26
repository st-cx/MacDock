[English](README.md) · 简体中文 · [Windows x64 便携版](https://github.com/st-cx/MacDock/releases/download/v50.0.2/MacDock-V50.0.2-Windows-x64.zip) · [发布说明](docs/release-v50.0.2.md)

# MacDock for Windows · v50.0.2

让程序坞在桌面上随时可用，在电影、演示和游戏全屏时让出空间。使用 Rust、Win32、tiny-skia 与 Direct3D 11，保留玻璃、图标放大、音乐控制、雨雪、小组件与多屏布局。

![窗口悬停时的 Dock、音乐控制和可隐藏的快捷按钮](docs/preview/dock.png)

**[下载 Windows x64 ZIP](https://github.com/st-cx/MacDock/releases/download/v50.0.2/MacDock-V50.0.2-Windows-x64.zip)**　[SHA-256 校验文件](https://github.com/st-cx/MacDock/releases/download/v50.0.2/MacDock-V50.0.2-Windows-x64.zip.sha256)　[快速上手](docs/quick-start.zh-CN.txt)　[验证记录和已知限制](docs/QA.zh-CN.md)

先退出旧版，完整解压 ZIP，保留 `fonts` 文件夹，再双击 `macdock.exe`。请使用普通用户权限。首次启动默认会隐藏 Windows 任务栏，想保留它可到「设置 → 菜单栏」关闭「隐藏 Windows 任务栏」。左上角菜单和程序坞空隙的右键菜单都能退出。

已在 Windows 11 x64 的独立桌面做窗口与绘制回归。Windows 10 22H2 x64 提供兼容路径，仍缺实机验证。便携包没有代码签名，可在 Releases 核对文件摘要。

## 先调成自己喜欢的样子

| 我想做什么 | 操作 |
|---|---|
| 调整整体大小 | 按住 Ctrl 在程序坞上滚动，或到「外观」拖动图标大小。基础尺寸为 16–128 个逻辑像素，悬停放大为 1–3 倍，距边缘 0–24 个逻辑像素。空间不足时自动收窄。 |
| 替换图标 | 「菜单栏 → 左上角图标」选择 Windows、苹果或自选图片。右键单个 Dock 应用还可独立换图、调比例、恢复原图。 |
| 只在全屏隐藏 | 默认已启用。将「非全屏时也自动隐藏」「全屏时移到屏幕边缘唤出程序坞」都保持关闭。最大化桌面窗口保留 Dock。 |
| 精简两侧 | 「程序坞 → 显示右侧快捷按钮」独立控制右侧操作，左侧媒体控制保留。右键可选仅显示此屏的运行窗口。 |
| 恢复熟悉的应用顺序 | 打开「应用与固定项 → 导入任务栏固定项…」，全选或逐个勾选，追加或确认替换。保持设置窗口打开即可撤销。只读取 Windows 固定项。 |
| 看网络与电量 | 开启菜单栏实时网速、音量或后台应用图标。点击网络查看上下行、物理网卡累计流量和地址。电脑和可报告电量的蓝牙设备在同一个面板。 |
| 让浅色小组件更清晰 | 「桌面 → 磨砂强度」可从 0 调至 100，编辑小组件窗口也会应用。便签和任务用内置编辑器，Ctrl+S 保存。 |

| 外观与实时预览 | Windows 任务栏固定项 |
|:--:|:--:|
| ![外观设置](docs/preview/appearance.png) | ![勾选固定项](docs/preview/pins.png) |

## 窗口切换与动画

收回窗口时，只有靠近图标的区域逐渐变柔、变淡。渐变跟着图标移动，支持底部、左侧和右侧 Dock。点按还原或中途反向点击，清晰度随动画恢复。无需另外打开开关。

[观看 7 秒对比](https://github.com/st-cx/MacDock/releases/download/v50.0.2/MacDock-V50.0.2-Genie.mp4) · [放大图](docs/preview/genie.png)　示例窗口使用实际渲染代码，含正常速度与四分之一速回放。

![带独立关闭按钮的窗口切换器](docs/preview/switcher.png)

按住 Alt 并点按 Tab，Shift+Tab 反向选择。松开 Alt 确认，Esc 取消。面板出现后，点 ×、中键、Delete、W 或 F4 可请求关闭一个窗口，应用仍能提示保存未完成的工作。分组时操作最前面的窗口。Q 可确认关闭整组。「通用」可以改成每窗口一项、仅当前屏幕，或关闭 Mac 风格的 Alt+Tab。

切换器使用独立键盘线程，图标加载、窗口枚举和背景绘制都不在按键回调里执行。快速按下并松开会直接切换。按下 Tab 后继续按住 Alt 约 68 毫秒开始显示面板。按键按到达顺序判断，列举窗口期间收到的下一组命令会排队。运行 `macdock.exe --switcher-status` 可查看本次启动以来的处理次数、快切、面板显示和系统切换事件等汇总。Windows 安全桌面、其他全局切换器和远程会话仍可能接管按键。

若管理员窗口在前台时仍出现系统切换器，可在「设置 → 通用 → 窗口切换」开启「兼容管理员窗口」。这项功能默认关闭。打开后，每次启动 MacDock 时，独立的 Alt+Tab 组件都会向 Windows 申请管理员权限。Windows 是否提示取决于系统策略。拒绝授权后保留普通模式，可关闭再开启此选项重试。关闭兼容选项、关闭 Mac 风格的 Alt+Tab 或退出 MacDock，组件都会退出。主程序保持普通权限，可能无法关闭管理员窗口。

首次启用时，MacDock 将随附的 Rust 组件写入 `%LOCALAPPDATA%\MacDock-StCX\Components`。启动前逐字节核对文件，只接受本次启动的组件。该组件仅向普通权限切换器传递预定义的切换命令，不保存输入内容，不添加服务、计划任务或额外的登录启动项。可从设置查看运行状态，或运行 `macdock.exe --switcher-status` 核对 `assist_requested`（已开启）和 `assisted`（当前已连接）。两个程序均未签名。

最小化与还原会跟踪当前图标中心，包括屏幕缩放、边缘方向、弹跳和悬停放大。Chrome 等窗口还原时优先使用系统保存的窗口状态，并校验先前位置，避免连续发送相互覆盖的还原请求。

## 整理应用与窗口

![用文件夹整理我的应用](docs/preview/apps.png)

启动台每次打开时在后台刷新已安装应用。右键添加到「我的应用」，点 + 选择便携 EXE 或 LNK。在「我的应用」将两个应用拖到一起并回车命名。可拖进现有文件夹，也可在文件夹内将图标拖到「我的应用」移出。右键文件夹重命名，Esc 返回。已有收藏或分组时，默认打开「我的应用」。搜索仍覆盖整个应用目录。

台前调度在「设置 → 桌面」开启。指针到左边缘中段可展开侧栏。开启左侧常驻时，窗口遮挡会让侧栏收起。横屏使用连续的系统实时缩略图，保留展开、缩放和滚动，移除了依赖私有接口的透视倾斜。窗口已关闭、句柄被重用或系统缩略图不可用时回退到标题卡。

单击窗口外露出的空白壁纸收起当前组，再点一次恢复。请避开图标和小组件。把鼠标移到屏幕最左边缘中段，稍等片刻，滚轮浏览并单击缩略图切换。按住 Shift 点击另一组，或将缩略图向右拖出侧栏，可与当前组合并。右键点多窗口组的缩略图可拆出一个窗口。

[下载离线练习指南](https://github.com/st-cx/MacDock/releases/download/v50.0.2/MacDock-V50.0.2-Guide-zh-CN.html)，在浏览器里打开后选择「练习台前调度」。可以直接在示例桌面上练习收起、恢复和分组，不影响正在使用的窗口。

[![点击示意图下载交互练习，图中右侧的白点是窗口外可单击的桌面空白处](docs/preview/stage-guide.png)](https://github.com/st-cx/MacDock/releases/download/v50.0.2/MacDock-V50.0.2-Guide-zh-CN.html)

![台前调度兼容模式与磨砂设置](docs/preview/stage.png)

遇到过左边缘闪退的机器，可以先打开「兼容模式（仅显示图标和标题）」。若首次绘制实时预览时程序突然中断，下次启动会尝试自动启用该模式。如果无法进入界面，请先退出所有 MacDock 实例，在解压目录使用 PowerShell。

```powershell
# 使用图标和标题启动台前调度
.\macdock.exe --stage-icons

# 或先关闭台前调度
.\macdock.exe --no-stage

# 异常退出后恢复任务栏、系统动画和暂存窗口，随后退出
.\macdock.exe --restore
```

## 升级、隐私与回退

- 初次运行尝试从 `%APPDATA%\MacDock-Preview-V2\config.json` 读取旧版的固定项、语言等基础偏好。保留旧目录，使用新的 `%APPDATA%\MacDock-StCX`。便签和任务分别为 `notes.txt` 与 `tasks.txt`。确认新版文件没有待保留内容后，可在退出两版程序的情况下手动复制这两个文件。
- 动画可能在 `%LOCALAPPDATA%\MacDock-StCX\snaps` 缓存窗口图像。排查台前调度时先查看新目录的 `stage-start.log`，仅分享版本、缩放、绘制模式和报错位置。请保护窗口标题、路径、使用历史、截图与登录信息。
- 菜单栏网速来自本机网卡计数，累计流量会随网卡重置而变化。点击查询公网地址才会请求 ipify.org。后台应用图标最多显示四项，打开一次后台应用面板可以刷新可用的托盘条目。无法取得的托盘项可能以运行中应用代替。电量取决于设备与系统驱动支持。
- 天气使用 Open-Meteo，网页搜索由浏览器打开。AI 用量统计和 Claude 额度查询默认关闭。启用用量统计后会读取本地工具日志，开启额度查询后才会使用已有授权请求 Anthropic。
- 自动更新检查默认关闭。「通用」可手动检查本 fork 的正式版本。检查、下载、安装分开进行。更新器验证 GitHub 资产摘要、文件清单和新版自检结果，替换失败时尝试回滚。回到原版前，请先取消新版登录启动并正常退出，再运行旧文件夹中的程序。

## 构建与验证

在 Windows x64 安装稳定版 Rust MSVC、Visual Studio C++ 生成工具和 Windows SDK。着色器在本机编译。以下命令在仓库根目录执行。

```powershell
cargo test --locked -- --test-threads=1
.\scripts\build-portable.ps1
```

脚本按顺序编译快捷键组件和主程序，并核对内置组件。仅编译主程序时可使用普通模式。打包器把 ZIP 与校验文件写入 `dist`，使用和更新器相同的白名单。单独运行构建结果时需将 `fonts` 放到可执行文件旁。需要独立桌面、硬件或网络的测试单独运行，见[验证说明](docs/QA.zh-CN.md)。

## 来源

本 fork 基于 [Yuniuy/MacDock v49.7.1](https://github.com/Yuniuy/MacDock/tree/4b445d2b7874570b6efb25913cc87c865deb9e97)，继承了其中文化、玻璃、桌面组件与多显示器工作。原始项目由 [Jayson Christopher Lim](https://github.com/GodrezJr2/MacDock/tree/22c6498d3637e7d3de081573e7df2db1c25d77f4) 创作。保留 [MIT 授权及原版权声明](LICENSE)。[Inter 与衍生的 Plate 字体](fonts/Inter-OFL.txt)以及[思源黑体](fonts/SourceHanSans-OFL.txt)使用 SIL Open Font License。界面插图由本项目的 Rust 渲染器生成，使用合成背景和固定的示例应用。

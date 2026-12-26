MacDock v50.0.0 让程序坞默认只在全屏时隐藏。按住 Ctrl 滚动即可调大小，Alt+Tab 新增关闭按钮，任务栏固定应用可按原顺序导入。台前调度改用公开的系统缩略图接口，新增兼容模式和首次预览中断保护。

## 下载和启动

下载下方的 **MacDock-V50.0.0-Windows-x64.zip**，退出旧版，完整解压并双击 `macdock.exe`。保留 `fonts` 目录。首次启动默认隐藏系统任务栏，左上角菜单选择「退出程序坞」即可恢复。便携程序未签名，校验值见同名 `.sha256` 文件。

## 这一版改了什么

- **台前调度**　处理首次触碰左边缘、源窗口消失、窗口句柄重用和缩略图创建失败。横屏保留实时卡片的滑动和缩放，取消依赖私有接口的透视倾斜。遇到驱动兼容问题，打开「设置 → 桌面 → 兼容模式」，或直接运行 `.\macdock.exe --stage-icons`。首次实时预览绘制中断后，下次启动会尝试自动切换到图标和标题。
- **程序坞**　全屏与普通最大化分别判断，按显示器决定是否隐藏。大小、悬停放大、边距、位置、动画与玻璃着色均可调，右侧快捷按钮可隐藏。吸入动画跟随图标当前位置，提示框也随弹跳移动。
- **窗口**　Alt+Tab 使用独立按键线程。点击 ×、中键或按 Delete、W、F4 可请求关闭单个窗口。修正 Chrome 最大化窗口最小化后还原尺寸异常。
- **启动台与固定项**　从 Windows 任务栏勾选应用，支持追加、确认替换和撤销。我的应用支持文件夹、便携程序与全库搜索。修正重载后图标错配。
- **菜单栏**　左上角可选 Windows、苹果或自选图片。提供音量、网速、流量、网络地址、后台应用快捷图标、电脑和支持设备的电量。公网地址由用户点击后查询。
- **桌面**　内置便签与任务编辑器，新增磨砂强度调节。改进竖屏和高缩放布局。Windows 10 使用保守的图标与玻璃路径。
- **更新与数据**　配置位于 `%APPDATA%\MacDock-StCX`。首次运行可继承旧固定项等基础设置。旧目录保留。自动检查更新与 AI 用量功能默认关闭。Rust 更新器检查 GitHub 资产 SHA-256、包内文件和新版自检，替换失败时尝试回滚。

## 验证范围

Windows 11 x64 独立桌面上，台前调度完成 12 轮边缘定时触发、额外 1,344 次展开和 7,728 次绘制。360 次 Dock 实绘测量中，目标中心与标记图标可见中心相差至多 0.707 个物理像素。另测了真实 Chrome 的最大化、普通窗口和全屏路径，以及 D3D11 三个方向的画面读回。

Windows 10 22H2 仍需实机验证。不同驱动、设备电量报告、任务栏格式、远程会话和其他快捷键工具会影响结果。若遇到闪退，优先尝试 `--stage-icons` 或 `--no-stage`。所有版本已退出时可运行 `.\macdock.exe --restore` 恢复任务栏、系统动画及暂存窗口。请勿公开上传完整日志、应用历史或窗口快照。

[中文说明](https://github.com/st-cx/MacDock/blob/v50.0.0/README.zh-CN.md) · [逐项验证和使用边界](https://github.com/st-cx/MacDock/blob/v50.0.0/docs/QA.zh-CN.md)

## English

Quit older versions, extract the entire Windows x64 ZIP and run `macdock.exe`. Keep `fonts` alongside it. This unsigned build hides the Windows taskbar by default. Quit Dock restores it.

This Rust fork adds full-screen-only hiding, Ctrl+wheel resizing, live animation targets, selectable taskbar imports, per-window close actions, Launchpad folders, direct volume and network controls, adjustable widget frost and a native notes editor. Stage Manager now uses public DWM previews with a title-card fallback. Use `--stage-icons` on affected machines or `--no-stage` to start without it. Private desktop and rendering tests ran on Windows 11 x64. Physical Windows 10 validation is pending.

[English guide](https://github.com/st-cx/MacDock/blob/v50.0.0/README.md) · [Upstream v49.7.1](https://github.com/Yuniuy/MacDock/tree/4b445d2b7874570b6efb25913cc87c865deb9e97)

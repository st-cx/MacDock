# MacDock v50.0.1 · Windows x64

## 快速切换

- 修复快速按下 Alt 和 Tab 时，较旧的系统按键状态可能覆盖刚收到的 Alt 按下事件。修复列举窗口期间收到的切换命令可能丢失的问题。
- 快速松开直接切换。要查看面板，点按 Tab 后继续按住 Alt。面板出现后可以用 ×、中键、W、Delete 或 F4 请求关闭一个窗口。Esc 取消。 修复管理员窗口中长按 Alt 时，主程序过早确认选中的问题。
- 切换桌面或收到系统切换事件后，会在快捷键空闲时复核监听状态。保留 Win+Tab 和 Ctrl+Alt+Tab。安全桌面、权限不同的前台窗口、远程会话及其他快捷键工具仍可能影响结果。
- 组件通过独立的消息窗口确认连接。面板枚举卡住时，快捷键处理不再依赖它的响应。检测到原生面板后会在松手时刷新监听，原组件也可在系统休眠后恢复连接。仍建议只启用一个全局切换工具。
- 新增 `macdock.exe --switcher-status`，仅在本机查询本次运行的处理次数和错误计数，不保存按键明细或窗口标题。

## 管理员窗口的可选支持

若管理员窗口在前台时仍出现系统切换器，可在「设置 → 通用 → 窗口切换」开启「兼容管理员窗口」。这项功能默认关闭。打开后，每次启动 MacDock 时，独立的 Alt+Tab 组件都会向 Windows 申请管理员权限。Windows 是否提示取决于系统策略。拒绝授权后保留普通模式，可关闭再开启此选项重试。关闭兼容选项、关闭 Mac 风格的 Alt+Tab 或退出 MacDock，组件都会退出。主程序保持普通权限，可能无法关闭管理员窗口。

首次启用时，MacDock 将随附的 Rust 组件写入 `%LOCALAPPDATA%\MacDock-StCX\Components`。启动前逐字节核对文件，只接受本次启动的组件。该组件仅向普通权限切换器传递预定义的切换命令，不保存输入内容，不添加服务、计划任务或额外的登录启动项。可从设置查看运行状态，或运行 `macdock.exe --switcher-status` 核对 `assist_requested`（已开启）和 `assisted`（当前已连接）。两个程序均未签名。

## 内存和流畅度

- Dock 完全滑出屏幕后暂停背后的窗口采样并释放中间画面。快切按需准备图标和玻璃，结束后释放面板画布。
- 收紧预览和文字缓存，缩小后台备用帧，保留直接点击时的原有动画采样分辨率。AI 用量组件分块跳过大段无关的图像和工具输出。
- 扇形窗口预览只保留卡片所需的画面，限制同时读取的窗口数，卡住的窗口使用图标。移除悬停时写入窗口标题的旧诊断日志。

## 台前调度操作

在「设置 → 桌面」启用。单击露出的空白壁纸收起当前窗口组，再点一次恢复。鼠标移到屏幕左边缘中段，点缩略图切换，滚轮浏览。按 Shift 点另一组或把卡片向右拖出侧栏可合并。右键点多窗口组合的缩略图可拆出一个窗口。

## 安装

下载 Windows x64 ZIP，核对同名 SHA-256 文件，退出之前的 MacDock 后完整解压。保留 fonts 目录，使用普通权限运行 macdock.exe。沿用 v50 的配置和固定项。桌面自动隐藏与全屏边缘唤出保持独立，本次更新不会替你改变这两项。便携版尚未签名。

[中文说明](https://github.com/st-cx/MacDock/blob/v50.0.1/README.zh-CN.md) · [验证范围](https://github.com/st-cx/MacDock/blob/v50.0.1/docs/QA.zh-CN.md) · [上一个版本](https://github.com/st-cx/MacDock/releases/tag/v50.0.0)

## English

This Rust patch addresses fast Alt+Tab sequences, queues commands during shell enumeration, and releases offscreen Dock and switcher buffers. Tap to switch directly or keep Alt held to see the panel. Existing preferences and pins carry over. Exit the previous instance, extract the complete unsigned x64 ZIP and run macdock.exe as a standard user.

If the Windows switcher still appears over an elevated window, open Settings → General → Window switching and enable Support administrator windows. It is off by default. When enabled, the bundled Alt+Tab component requests administrator rights each time MacDock starts. Windows controls whether a prompt appears. If you decline, normal switching remains available. Toggle the option off and on to retry. The component exits when you disable this option, disable Mac-style Alt+Tab or quit MacDock. Keep MacDock itself at normal privilege. It may be unable to close elevated windows.

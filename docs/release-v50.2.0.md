# MacDock v50.2.0 · Windows x64

## 固定应用和后台应用可以混排

按住程序坞上的应用图标，左右拖到新位置，看到空位后松手。即使计算器没有固定，也可以把它放到两个固定应用中间。应用能用相同身份识别时，关闭再打开仍会回到原位。左右侧程序坞沿纵向拖动。

[看计算器从第七位移到第二位](https://github.com/st-cx/MacDock/releases/download/v50.2.0/MacDock-V50.2.0-Drag.mp4) · [中文操作指南](https://github.com/st-cx/MacDock/releases/download/v50.2.0/MacDock-V50.2.0-Guide-zh-CN.html) · [最小化动效演示](https://github.com/st-cx/MacDock/releases/download/v50.2.0/MacDock-V50.2.0-Genie.mp4)

- 同一帧内按下并松手也能排序。拖动过程中有落点轮廓，周围图标自动让位。取消拖动或丢失鼠标捕获时恢复原序。
- 拖动未固定的图标不会把它固定，也不会退出应用。固定图标向程序坞外拖远后松手仍会取消固定。仅在通知区域驻留的应用仍从「后台应用」打开。Windows 任务栏顺序保持原样。
- 到「设置 → 程序坞 → 快捷功能」分别控制左侧音乐和右侧快捷按钮。现有隐藏偏好保留。

## 其他更新

- 全屏启动台直接在显示缓冲区绘制，2560 × 1440 下少用一张约 14 MiB 的临时位图。台前调度和全屏过渡跟随桌面合成器刷新，保留计时器回退。小组件编辑器复用已模糊的小图。
- 启动台搜索在框内显示正在输入的拼音，候选词由系统输入法提供。右键菜单关闭后可回到应用面板原来的搜索。
- Chrome 多个资料目录优先匹配正确的快捷方式。新未读通知可以再次提醒。托盘按图标原始大小读取，保留动态角标。Windows 标志与高亮框居中，设置窗口的阴影在边缘渐隐。
- 打开「后台应用」时先合并首批通知，记住上次的位置。Steam、Wallpaper Engine 主进程回复较慢时会短暂预留位置，等图标可用后再淡入。来自同一主进程的重复图标只显示一个，原来的注册失效时可回到另一个可用入口。这样做不影响其他应用的多账号图标。
- 只显示程序实际提供的入口。应用回复太晚，图标仍可能稍后出现。用隔离桌面的两个测试窗口验证了 33 项登记合并为 32 格和按住时切换接收入口的处理，尚未在报告人的软件版本上验证。

## 安装与验证

下载 ZIP 和同名 SHA-256 文件，核对摘要后退出旧版，完整解压到独立目录，用普通权限运行 macdock.exe。程序未签名。此分支沿用自己的数据目录，升级前建议备份。管理员窗口兼容组件由用户在设置中选择开启，Windows 可能提示确认。

[改进汇总](https://github.com/st-cx/MacDock/blob/v50.2.0/docs/changes.zh-CN.md) · [复验记录与局限](https://github.com/st-cx/MacDock/blob/v50.2.0/docs/QA.zh-CN.md) · [上一版](https://github.com/st-cx/MacDock/releases/tag/v50.1.0)

在 Windows 11 隔离桌面测试了三种停靠方向、六档缩放和两种动效设置。图标落点、预览和绘制耗时受设备与工作负载影响。Windows 10、特定第三方输入法与应用、个别设备的左侧边缘崩溃仍需对应机器复测。

## English

Drag any visible Dock tile between pinned apps, including minimized or unpinned running groups. Release to save the order. Pin membership and the native Windows taskbar stay unchanged. Settings now has independent left-side music and right-side shortcut switches. This release also improves full-screen painting, search composition, Chrome profile matching, notification updates and tray icon fidelity. Background Apps batches startup replies, reserves positions briefly for delayed Steam and Wallpaper Engine items and folds duplicate entries from the same main process into one live cell.

Verify the ZIP, quit the previous version, extract the entire folder and start macdock.exe as a standard user. The build is unsigned. The optional elevated hotkey component stays off on new installations unless you enable it.

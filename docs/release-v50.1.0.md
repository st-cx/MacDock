# MacDock v50.1.0 · Windows x64

## 靠近图标时逐渐虚化，来回速度可以分开调

点按图标收回窗口时，只有接近图标的部分逐渐变柔、变淡。窗口反向展开时恢复细节。底部、左侧和右侧程序坞都使用图标当前的落点。想让收起快一些、展开慢一些，在「设置 → 动效」分别调整最小化和恢复时长，范围为 0.15–1.50 秒。旧配置会沿用原来的速度。开启「减弱动态效果」时，两个方向都用短动画。

[7 秒动画示例](https://github.com/st-cx/MacDock/releases/download/v50.1.0/MacDock-V50.1.0-Genie.mp4) 使用 v50.0.2 的实际渲染器与合成窗口，展示本版沿用的渐变效果。演示含正常速度和四分之一速回放。

## 从这里调整外观和习惯

- **材质与外观**　「材质」可选玻璃、磨砂或纯色并设置背景不透明度。「外观」可显示图标倒影。图标和文字不会随背景淡掉。
- **菜单栏**　可在主屏幕顶部按需展开，不占窗口工作区。移开鼠标会收起，菜单打开期间保持显示。独占全屏时不弹出。
- **时钟与输入法**　可显示当前输入法和中英文模式，也可用 `MM月dd日 ddd HH:mm:ss` 自定义时间。输入后界面会显示预览，按 Enter 保存、Esc 取消。状态读取取决于输入法的支持。
- **应用与固定项**　可独立设置关闭窗口和退出应用前是否确认。回收站右键选择「从程序坞移除」只隐藏图标，此页可恢复。设置窗口左上角常显关闭、最小化和缩放符号。
- **未读提醒**　新的闪烁请求、增加的未读数或更新的系统通知可以再次提醒。开启通知角标时，无具体数字的请求显示红点。应用必须向 Windows 报告新事件。

## 兼容性与资源占用

- 启动台、应用窗口和聚焦搜索把光标和候选框位置交给 Windows，避免中文候选窗跑到屏幕角落。
- 后台应用列表能为有回调但没有图像的图标生成占位。若便携应用仍缺失，点列表底部「Windows 通知区域」。任务栏由 MacDock 隐藏时将临时显示约 20 秒。某些系统需要手动点任务栏右侧的上箭头。
- 同时收起多个大窗口时，前台图像保留原有画质，较大的后排快照按组合缩小。合成测试中，四张 1080p 后排图像合计从 31.64 MiB 减到 16.00 MiB。这只统计输出图像，进程总内存会随窗口、驱动和实际操作变化。
- 上游 #1–#10 的对应改动和边界见[验证记录](https://github.com/st-cx/MacDock/blob/v50.1.0/docs/QA.zh-CN.md)。Windows 10、报告中的 FluidCursor、第三方输入法和聊天软件的实际表现仍待对应环境验证。

## 升级

先退出旧版，完整解压 ZIP，保留 fonts 目录，以普通权限启动 macdock.exe。便携包没有代码签名，请核对 SHA-256。已在使用 v50 的用户继续沿用配置、固定项和登录选项。快速按放 Alt+Tab 直接切换，按住 Alt 显示面板。「通用 → 兼容管理员窗口」在新安装时默认关闭，开启后独立快捷键组件会随 MacDock 启动并向 Windows 申请管理员权限。主程序保持普通权限。

[中文图解与练习](https://github.com/st-cx/MacDock/releases/download/v50.1.0/MacDock-V50.1.0-Guide-zh-CN.html) · [源代码与使用说明](https://github.com/st-cx/MacDock/blob/v50.1.0/README.zh-CN.md) · [上一版](https://github.com/st-cx/MacDock/releases/tag/v50.0.2)

## English

This Rust release adds independent minimize and restore timing, top-edge menu bar auto-hide, a custom clock with preview, optional input mode, three Dock materials, opacity, reflections and controls for the Recycle Bin and close confirmations. It keeps the localized blur near the live icon. Search fields now supply a native caret and candidate anchor. A Windows notification area shortcut helps reach portable apps. Group animations limit rear image buffers while preserving the front image.

Exit the previous build, verify the ZIP, extract all files and start macdock.exe as a standard user. The package is unsigned. The optional elevated shortcut component stays off on fresh installs. Windows 10, individual IMEs and third-party notification behavior still require device-specific verification. [English guide](https://github.com/st-cx/MacDock/blob/v50.1.0/README.md).

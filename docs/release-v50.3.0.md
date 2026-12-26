# MacDock v50.3.0 · Windows x64

## 顶部后台应用可以跨行排序

展开顶部菜单栏的「后台应用」，按住图标拖到目标位置。蓝框标记落点，周围的图标会让出空位。松手保存，面板保持打开。拖到面板外松手或按 Esc 可以取消。轻点仍打开应用，右键仍显示菜单。

- 可识别的图标会在关闭面板、重启 MacDock 和重新登录后恢复相对顺序。尚未回复的图标会短暂留空，空位无法点击。长时间未出现的应用不占用网格，回来时再按保存顺序排列。
- 顶部排序与底部程序坞分别保存。系统通知区域的顺序不变。应用在更新后变更身份，或同一程序提供多个无法区分的图标时，可能需要重新拖动。
- 新版只在有效拖放后写入排序，不保存图标提示文字、窗口句柄或进程号。可用的前四个入口会同步到已开启的菜单栏快捷图标。

## 全屏游戏切出时不再触发收纳动画

点按程序坞上的活动应用图标才触发 MacDock 收纳动画。游戏失焦、Alt+Tab、窗口标题栏的最小化按钮、菜单命令和应用自行最小化都不会触发。取消了对系统最小化事件的订阅和标题栏按钮附近的预截图。点图标收起时仍保留图标对齐、末段虚化和反向还原。

## 两个窗口之间拖文件

开启台前调度后，先打开来源窗口。把指针移到屏幕最左侧中段，按住 Shift 单击目标组的缩略图，再松开 Shift。两窗同组后可以拖动标题栏到屏幕左右边缘并排，随后拖文件。右键点击多窗口组卡片可以拆出一个窗口。

[中文操作指南](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Guide-zh-CN.html) · [程序坞混排演示](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Drag.mp4) · [点击收纳演示](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Genie.mp4)

已经使用本分支的用户可退出旧版后解压便携包，保留原数据目录和固定应用。主程序以普通用户权限运行。仅已选择兼容管理员窗口的用户会启动独立的快捷键组件。

## English

Drag across rows in Background apps. Release over a live icon to save, or press Esc to cancel. Identifiable icons keep their order across restarts. The Dock and Windows notification area remain independent. The MacDock minimize animation now starts only from an explicit Dock icon click. Leaving a fullscreen game, Alt+Tab and native minimization no longer trigger it.

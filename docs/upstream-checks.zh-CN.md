# MacDock 上游分支复测记录

基线为 [Yuniuy/MacDock v49.7.1](https://github.com/Yuniuy/MacDock/commit/4b445d2b7874570b6efb25913cc87c865deb9e97)。以下分支各自在这份基线上构建，不需要先合并其他分支。环境为 Windows 11 x64 build 26100，使用 Rust MSVC 工具链和上游锁定的依赖。下方记录的是分支补丁的测试，与包含更多功能的 [v50.1.0 验证记录](QA.zh-CN.md) 分开。

## Launchpad

[问题 #9](https://github.com/Yuniuy/MacDock/issues/9) · [坐标转换测试](https://github.com/st-cx/MacDock/blob/08640ea0271b71e248acddd974349b2ef0b9a40d/src/flyout/ime.rs#L123) · [完整改动](https://github.com/st-cx/MacDock/commit/08640ea0271b71e248acddd974349b2ef0b9a40d)

分别在经典全屏启动台和浮窗应用列表输入空字符串、「搜」和「搜索」。每种状态下给渲染器传入 100%、125%、150%、175%、200%、300% 六种比例。每一列的分母均为 2 × 3 × 6，统计横纵坐标均与绘制光标一致的次数。

| 版本 | 系统插入点 | 输入法组合框 | 候选窗口锚点 |
|---|---:|---:|---:|
| 上游 v49.7.1 | 0/36 | 0/36 | 0/36 |
| 分支 08640ea | 36/36 | 36/36 | 36/36 |

在独立的非输入桌面使用样例内容和合成底图。测试副本将闪烁光标固定在可见帧，记录绘制路径实际使用的客户区像素坐标。对测试窗口触发组合开始和候选框打开的消息，分别用 `GetCaretPos`、`ImmGetCompositionWindow` 和 `ImmGetCandidateWindow` 读取锚点。候选框采用 `CFS_EXCLUDE`，同时检查排除范围覆盖输入行。用于记录坐标的临时插桩没有放入交付代码。

这些数值描述 Windows 接收到的位置。第三方输入法是否遵循该位置还需用相应版本实际输入复核。手测时可先检查空搜索框，再输入拼音，翻页选词，关掉启动台后重新打开，确认候选栏贴近输入行，窗口失焦后不残留系统光标。

```powershell
cargo test --locked -- --test-threads=1 flyout::ime:: launchpad:: apps::
```

该命令覆盖分支自带的坐标变换、搜索和翻页回归，21 项通过，3 项标记为按需运行。上述 36 组 Win32 回读为额外集成实验。

## Tray

[问题 #8](https://github.com/Yuniuy/MacDock/issues/8) · [托盘注册测试](https://github.com/st-cx/MacDock/blob/ccc0c5274a3876d383b5b91d502ee0dca16abe68/src/tray.rs#L484) · [完整改动](https://github.com/st-cx/MacDock/commit/ccc0c5274a3876d383b5b91d502ee0dca16abe68)

用进程内的消息窗口接收回调，以模拟注册包进入现有托盘处理逻辑。只提供回调，或回调有效但图像为空时，上游基线在两处可见性断言失败。补丁对有可用回调和有效接收窗口的项目绘制首字符，收到正常图像后仍使用原单元格。额外检查了隐藏、撤销、销毁、复用 GUID 和接收窗口不匹配的情况。

```powershell
cargo test --locked tray:: -- --test-threads=1
```

7 项通过。没有向第三方程序发送鼠标事件。没有测试报告者使用的 FluidCursor 版本。若程序未向临时托盘宿主重新注册，或根本没有回调，单靠此补丁无法显示应用菜单。

## WIC

[线程与图像测试](https://github.com/st-cx/MacDock/blob/bc6ac47f6e25b014c26abf4991036ed6de44708b/src/gfx.rs#L1688) · [完整改动](https://github.com/st-cx/MacDock/commit/bc6ac47f6e25b014c26abf4991036ed6de44708b)

独立运行上游的 PNG 往返测试时，编码成功，重新读取失败。图像解码入口在新线程上没有初始化 COM。补丁让解码作用域覆盖 WIC 对象的完整生命周期，已在 STA 的调用者保留自己的初始化状态。

```powershell
cargo test --locked -- --test-threads=1 png_roundtrip ico_selects_the_smallest image_decode_keeps_the_workers menu_glass_keeps_rounded
```

4 项通过，包括新线程读图、损坏图像、STA 与 MTA 切换、已有 MTA 上的嵌套调用。该结果不能推断其他机器的闪退原因。

## 测试边界

- 逐个分支运行常规测试。输入法分支通过 265 项，托盘分支通过 266 项。这两个分支未纳入上游现有的 PNG 往返和 PowerShell 离线更新测试。WIC 分支通过 266 项，仅排除 PowerShell 测试。各分支另有 81 项默认跳过。
- 上游原始 PowerShell 离线替换测试在本机未通过。以上分支均保留上游更新程序、仓库地址与版本号。
- 输入法分支有一次在测试菜单玻璃时进程异常终止，退出码为 `0xc0000005`。单独复测以及上述分支回归中该项均通过，未能确认原因。未将该异常计作已修复。

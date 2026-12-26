# MacDock 上游分支复测记录

## 独立提交与组合测试

单项提交均来自独立分支，保留上游仓库地址、版本和更新流程。下表链接对应受测的提交，审阅、合并与工单状态请以原仓库为准。

| 上游 PR | 该分支覆盖的范围 | 受测提交 |
|---|---|---|
| [#12](https://github.com/Yuniuy/MacDock/pull/12) | 输入法组合框、候选位置和光标 | [`08640ea0`](https://github.com/st-cx/MacDock/commit/08640ea0271b71e248acddd974349b2ef0b9a40d) |
| [#13](https://github.com/Yuniuy/MacDock/pull/13) | 托盘先有回调、后有图像的入口和旧回调清理 | [`f4c091e0`](https://github.com/st-cx/MacDock/commit/f4c091e05da2790c950878871a1b84351ac023c3) |
| [#14](https://github.com/Yuniuy/MacDock/pull/14) | 工作线程上 WIC 解码前初始化 COM | [`bc6ac47f`](https://github.com/st-cx/MacDock/commit/bc6ac47f6e25b014c26abf4991036ed6de44708b) |
| [#15](https://github.com/Yuniuy/MacDock/pull/15) | 在编辑页打开内置便签 | [`64e1b5a8`](https://github.com/st-cx/MacDock/commit/64e1b5a8a81577f441d26d6a5b30060fbbbf88e3) |
| [#16](https://github.com/Yuniuy/MacDock/pull/16) | 小组件与图库统一磨砂背景 | [`18aaf4e6`](https://github.com/st-cx/MacDock/commit/18aaf4e62439e312545ceb3d2e784502ee9c3cef) |
| [#17](https://github.com/Yuniuy/MacDock/pull/17) | 台前调度左边缘预览失效时的兼容回退 | [`7103503f`](https://github.com/st-cx/MacDock/commit/7103503fcde0b8f7a437538b52f68552f38cd30f) |
| [#24](https://github.com/Yuniuy/MacDock/pull/24) | 匹配正在运行的 Chrome 资料目录与快捷方式 | [`3ffa53d6`](https://github.com/st-cx/MacDock/commit/3ffa53d694bd7d782020661452e65b3440a0752a) |
| [#25](https://github.com/Yuniuy/MacDock/pull/25) | 未读通知变化后重新提醒 | [`83011a0d`](https://github.com/st-cx/MacDock/commit/83011a0d67aabace8de92d6917197b31681817a1) |
| [#27](https://github.com/Yuniuy/MacDock/pull/27) | 菜单栏 Windows 标志居中 | [`d66310dc`](https://github.com/st-cx/MacDock/commit/d66310dcd36d3ecc132cc895e9850cd39c8878f7) |
| [#28](https://github.com/Yuniuy/MacDock/pull/28) | 单独隐藏程序坞左侧音乐控制 | [`35c644bc`](https://github.com/st-cx/MacDock/commit/35c644bc1522f67b3c0e7ad94e39fdb9bba34123) |
| [#30](https://github.com/Yuniuy/MacDock/pull/30) | 保留通知区图标原始尺寸与角标 | [`b95b198a`](https://github.com/st-cx/MacDock/commit/b95b198a8cfc5fb1870c4b8c219e6ee5a4408630) |
| [#31](https://github.com/Yuniuy/MacDock/pull/31) | 同一 Wallpaper Engine 主进程的多条通知登记共用一个格子 | [`035ed6f4`](https://github.com/st-cx/MacDock/commit/035ed6f4fe141da80b81700eb7f4f6f5aabbf75d) |

组合测试使用 [v49.8 的源码](https://github.com/Yuniuy/MacDock/commit/eba48d379a95b2007ab6ea69948ee22e8eabe61c)。逐个合并上表的提交再运行常规测试，334 项通过、107 项默认按需运行。另有 1 项原版 PowerShell 更新助手用例在本机失败，本次过滤了这一项。加入 WIC 修复后，组合分支包含 PNG 往返测试。

- #17 和 #28 都在 `src/fly_settings.rs` 新增一个设置。两项一起应用时保留两边的枚举、开关和分发逻辑。在这个基线上，合并后的 `ALL` 数组为 66 项，各页开关数量为 `[13, 9, 4, 6, 0, 5]`。其他版本应按实际控件重新核对。
- #13 和 #30 都处理托盘注册。#13 后续提交移除了依赖旧图标句柄的判断，重新登记时清空旧图与回调。#30 负责原始尺寸。两项组合后仍覆盖无图像的占位与角标刷新。
- #31 仅处理同一 Wallpaper Engine 主进程的重复入口。Steam、延迟登记时的留位和淡入、程序坞混合排序仍在本分支。

## Wallpaper Engine 复测

[上游问题 #29](https://github.com/Yuniuy/MacDock/issues/29) · [可复测的模拟登记](https://github.com/st-cx/MacDock/blob/035ed6f4fe141da80b81700eb7f4f6f5aabbf75d/src/tray.rs#L460-L510)

上游分支的两个消息窗口发送三条不同 ID 的模拟登记。原筛选逻辑显示三条。补丁对已识别的同一 Wallpaper Engine 进程显示一个入口，同时保留底层三条登记。普通多图标应用仍显示三条。删除、隐藏、回调变化和鼠标按下时替换入口均有回归测试。

```powershell
cargo test --locked -- --test-threads=1 tray::tests::wallpaper_ fly_tray::wallpaper_
```

在 Windows 11 上还做了单独对照。每款应用选取两个真实窗口用于判断进程归属，每个窗口在测试内存里构造两项登记。未向真实程序发送消息，也没有接管通知区。

| 同一进程的四项模拟登记 | v49.8 原筛选方式 | #31 独立补丁 | v50.2.0 分支 |
|---|---:|---:|---:|
| Wallpaper Engine | 4 | 1 | 1 |
| Steam | 4 | 4 | 1 |

公开测试使用自建消息窗口，不依赖用户安装的软件。进程归属对照使用临时测试程序，不能由此判断实际客户端发送消息的时间，也不能证明已在最初反馈的设备上完全解决。

独立分支通过 317 项常规测试，104 项按需执行。排除原分支在本机失败的 PNG 往返和 Windows PowerShell 更新助手。首次运行时，指定独立 Cargo 输出目录后，上游的 `packaged_icons` 测试缺少它固定使用的相对目录 `target`。在测试工作树创建该目录后原测试通过。

## 首批三个补丁的基线

首批测试使用 [v49.7.1](https://github.com/Yuniuy/MacDock/commit/4b445d2b7874570b6efb25913cc87c865deb9e97)。下方保留当时的基线、修复前后对照和测试范围。#13 首次提交后的补充改动见上表。测试环境为 Windows 11 x64 build 26100 和 Rust MSVC。完整功能分支的测试见 [v50.2.0 验证记录](QA.zh-CN.md)。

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

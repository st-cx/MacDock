# MacDock v50.0.2 验证记录

本次针对 [Yuniuy/MacDock v49.7.1](https://github.com/Yuniuy/MacDock/tree/4b445d2b7874570b6efb25913cc87c865deb9e97) 的 Windows x64 分支。验证环境为 Windows 11 build 26100、Rust x64 MSVC。版本号、源码标签和应用内更新标识均为 v50.0.2。

**已验证的范围**包括 Rust 单元测试、隔离桌面中的真实窗口、D3D11 渲染读回、便携包自检与更新回退。隔离测试只使用样例窗口。另在 Windows 11 上用普通权限的主程序和可选的管理员快捷键组件做了实际使用测试。不同 Windows 版本、硬件驱动、第三方快捷键工具及长时间日常使用仍有差异。

## v50.0.2 的动画与内存验证

[7 秒并排对比](https://github.com/st-cx/MacDock/releases/download/v50.0.2/MacDock-V50.0.2-Genie.mp4)使用合成窗口和桌面。两边均由同一套 Direct3D 11 网格渲染，左边关闭图标附近的渐变，右边开启。先按正常速度收回和展开，再以四分之一速度放大观察收束位置。

![收回时同一帧的局部对比](preview/genie.png)

- 动画以本帧实际图标的中心为目标。前 20% 保持原图，局部效果逐渐增强，进度到 60% 时达到最大。作用半径是图标短边的 1.45 倍，限制在 26 至 144 个物理像素。时间反向时按同一进度计算，图标本身不参与虚化。
- 隐藏的 Direct3D 11 交换链分别在两个目标处读回像素。实心测试纹理的中心与外围采样点的透明通道分别为 153 和 197，范围外最大差值为 0。三种方向、360 次图标定位的结果见下文。CPU 回退使用预乘颜色和五行局部缓冲，测试覆盖负坐标、边界、重复反向和无效尺寸。
- CPU 回退绘制基准独立运行 5 轮，每轮 60 帧，平均耗时的中位数为 0.64 毫秒，所有轮次中最慢的一帧耗时 6.04 毫秒。该测量不含窗口抓图、系统合成、刷新等待或驱动调度。
- 另用同一输入分别调用 [v50.0.1 的横向和纵向模糊](https://github.com/st-cx/MacDock/blob/v50.0.1/src/gfx.rs) 和[当前实现](../src/gfx/glass_blur.rs)。按原顺序执行三遍。960 组小尺寸及 8 组面板尺寸逐字节一致，包括半径超过边长的情况。下表列出其中 5 组。每组交换执行顺序，预热两次，对三轮各自的中位数再取中位数。缓冲字节数按像素行和列累加器计算，不含输入画面和分配器的额外开销。

| 尺寸，半径 | 每轮次数 | 临时缓冲 v50.0.1 → v50.0.2 | 单次耗时 v50.0.1 → v50.0.2 |
|---|---:|---:|---:|
| 1370 × 180，3 | 21 | 1,008,320 → 60,280 字节 | 3.866 → 2.250 毫秒 |
| 1850 × 255，17 | 19 | 1,916,600 → 288,600 字节 | 7.817 → 4.551 毫秒 |
| 1920 × 1080，14 | 11 | 8,325,120 → 253,440 字节 | 32.552 → 18.583 毫秒 |
| 2560 × 1440，17 | 9 | 14,786,560 → 399,360 字节 | 57.802 → 34.515 毫秒 |
| 3840 × 2160，22 | 5 | 33,239,040 → 752,640 字节 | 135.793 → 84.245 毫秒 |

这些数字只描述玻璃和阴影的模糊步骤。运行时总内存还受可见窗口数、图像预览、图形设备和共享库等影响。启用管理员窗口兼容时，还需计入独立快捷键进程。

## v50.0.1 的回归测试

- 快速按放和长按分开测试。隔离桌面上的测试副本以 96 个样例窗口替代真实窗口，绕开全局输入、系统激活、提权和屏幕抓取，直接向处理函数传入模拟事件。普通路径和组件路径各跑 512 组正向和反向切换，核对目标、重复消息与会话结束。另检查 10 次关闭单个窗口、45 条过期消息和组件断开后的普通模式。
- 管理员窗口在前台时，普通进程的按键状态查询可能失去可见性。新逻辑由接手这一组按键的组件负责松手确认。测试在长按期间反复让普通进程返回“已松开”，共 21 次轮询，面板仍持续显示。组件失联则取消该次选择。
- 试用版的一段 220 秒交互中，组件处理 425 次 Tab，未检测到系统切换面板。但在下一轮重启后又检测到 2 次原生面板，后续连续切换暂未复现。该观察仅代表这台 Windows 11 电脑的这次使用，安全桌面、其他快捷键工具和远程输入不在保证范围内。
- 对上一轮复现的排查发现，旧连接检查会在面板忙于枚举窗口时一起等待。测试中让模拟面板停止处理消息，原路径在 220 毫秒后超时。将检查移至独立的消息窗口后，面板仍阻塞时 6 次检查均成功。验证了原生面板出现后的刷新请求和模拟休眠后的恢复，拒绝冒用或已撤销的进程。该测试没有向真实窗口发送快捷键，无法单凭计数确定那两次出现原生面板的唯一原因。
- 管理员兼容功能默认关闭。测试检查旧版选项不会导入授权，重置先撤销授权，启动前检查组件字节，连接只接受本次子进程，禁用后不再接受心跳。组件不接收任意程序路径、窗口标题或文本命令。Windows 决定是否要求确认，可参考 [Microsoft 的 UAC 设置说明](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/user-account-control/settings-and-configuration)。
- 在独立桌面创建九个 1920×1080 的测试窗口，向窗口发送 WM_PRINT 绘制已知黑白图案。125% 缩放时，原尺寸像素合计 74,649,600 字节，卡片保留 6,806,880 字节（580×326，每像素 4 字节）。检查缩放前后尺寸、像素方向和透明度。该对比仅含待显示图片，不含 GDI 临时画布、驱动、DWM 或其他进程内存。受保护或不支持抓图的窗口仍可能只显示图标。预览抓取限制为两个工作线程，待处理超时后用图标代替。
- 自动测试与界面图使用合成样例。常规测试、显式运行的图形测试与运行时观察分开计数。下文引用上一版数据时会单独列出版本。

## 上游问题逐项对照

2026 年 12 月 26 日复核上游公开 Issue，列表共 7 条。下表描述此 fork 的改动。上游工单状态由上游维护者决定。

| 报告 | 在哪里使用 | 覆盖范围与限制 |
|---|---|---|
| [#1 菜单标志、大小、音量和电量](https://github.com/Yuniuy/MacDock/issues/1) | 菜单栏、外观、程序坞 | Windows、苹果、自选图片，独立音量面板，滚轮音量，Ctrl+滚轮缩放，电脑和无线设备电量。已验证开关与图标路由，耳机、鼠标、键盘需向 Windows 报告电量。 |
| [#2 Chrome 恢复尺寸](https://github.com/Yuniuy/MacDock/issues/2) | 最小化后从程序坞还原 | 读取系统窗口放置状态并核对 HWND、进程与之前的普通窗口边界，消除重复还原。独立 Chrome 配置完成 4 次最大化还原和 2 次普通还原。 |
| [#3 内置便签](https://github.com/Yuniuy/MacDock/issues/3) | 桌面小组件的便签和任务 | 原生文本编辑控件、深浅外观、快捷保存、未保存提醒、外部改动检测。测试实际编辑控件的中文、表情、换行、UTF-8 BOM 和冲突处理。 |
| [#4 Windows 10 闪退和 Chrome](https://github.com/Yuniuy/MacDock/issues/4) | 桌面、启动与恢复 | 检查系统能力，移除侧栏私有 DWM 调用，保护失效窗口与资源分配失败路径。Windows 11 上验证 Chrome 及侧栏。缺少原崩溃堆栈与对应 Windows 10 机器，随机闪退仍待原环境确认。 |
| [#5 Windows 10 支持](https://github.com/Yuniuy/MacDock/issues/5) | 自动选择兼容路径 | 面向 Windows 10 22H2 x64 适配。根据版本使用 Segoe MDL2 Assets、静态玻璃和保守的桌面接口。已做模拟版本判断和发布程序导入表检查，未做 Windows 10 实机验收。 |
| [#6 启动台、网络和后台图标](https://github.com/Yuniuy/MacDock/issues/6) | 应用与固定项、菜单栏 | 自定义首页、文件夹、便携 EXE/LNK、应用扫描、速率和物理网卡累计量、局域网地址及按需公网地址。后台图标最多四个，Windows 允许的托盘数据有限，未识别的托盘项可能使用运行中应用补充。 |
| [#7 磨砂强度](https://github.com/Yuniuy/MacDock/issues/7) | 桌面 → 磨砂强度 | 控制模糊半径和底色，覆盖编辑窗口。用合成纹理验证明暗对比、模糊和像素变化，保留浅色外观。 |

## 台前调度左边缘

原侧栏在首次横屏展开时调用私有的 `dwmapi.dll` 序号 147。不同系统构建上无法依赖这条接口。这是代码审查发现的风险，具体设备上的故障原因仍需该设备的崩溃记录确认。

本版使用 [DwmRegisterThumbnail](https://learn.microsoft.com/en-us/windows/win32/api/dwmapi/nf-dwmapi-dwmregisterthumbnail) 与 [DwmUpdateThumbnailProperties](https://learn.microsoft.com/en-us/windows/win32/api/dwmapi/nf-dwmapi-dwmupdatethumbnailproperties)。每个槽位持有对应的窗口及进程身份，注册失败仍保留位置。横屏采用一张连续缩略图，取消旧的私有透视变形。兼容模式直接绘制标题和图标，跳过实时缩略图和切换飞行动画。

- 每个显示器第一次绘制非空实时预览前尝试在本机建立短暂标记。完成绘制后即移除，常规动画帧不重复写标记。若进程在该步骤中断，重启会尝试启用兼容模式。测试子进程在保护范围内直接退出，父进程验证标记只被消费一次。文件夹不可写会影响这项自动保护。
- 初次长测额外展开 672 次、绘制 3,864 次，GDI 与 USER 对象数均由 18 / 15 保持为 18 / 15。静态链接的发布测试又完成 12 轮边缘定时触发、额外 1,344 次展开和 7,728 次绘制，累计 1,116 次有效缩略图观测。该轮 GDI / USER 由 35 / 19 变为 35 / 18。
- 最终发布代码另跑一次上限 64 轮的压力参数。12 轮定时器触发后，额外展开 1,792 次、绘制 10,304 次，累计 1,488 次有效缩略图观测，GDI / USER 从 35 / 19 变为 35 / 18。对象数在测试结束时没有增长，仍需长期运行观察。
- 测试包含 7 组显示参数、负坐标、竖屏、不同缩放、0/1/4/8 个窗口分组、错误进程标识和中途销毁窗口。使用独立桌面中的真实测试窗口，模拟指针坐标与定时器。没有移动用户的真实鼠标。
- Chrome 测试另外对同一真实窗口分别做了 6 次实时侧栏和 6 次标题卡展开。使用临时空白配置，不读取日常浏览器数据。

排查入口见[快速上手](quick-start.zh-CN.txt)。新版本在 `%APPDATA%\MacDock-StCX\stage-start.log` 中记录程序版本、系统内部版本、显示器尺寸、缩放和绘制模式。`recovered=true` 表示启动时发现一次绘制中断。请先去掉私人内容再分享排查信息。

## 动画、全屏和 Alt+Tab

- 用半透明窗口真实绘制标记图标，在底部、左侧、右侧分别测量。覆盖 100%、125%、150%、175%、200%、300% 缩放和 16、38、64、128 四种尺寸，静态与弹跳放大合计 360 次。标记可见中心到动画目标的最大距离为 0.707 个物理像素。该结果衡量规则图标的几何对齐，非对称图片的视觉重心可能不同。
- 在隐藏 D3D11 交换链读回三个方向的网格图像。验证首帧方向、接近收束时的覆盖及最后一帧无残影。抽测进度 0.83 时，每个方向离目标中心最近的有效像素均为 0.707 像素。
- 在 Chrome 和 Win32 窗口发送系统最小化命令，经实际还原函数验证尺寸。Chrome 最大化窗口识别为普通桌面窗口，启动全屏的窗口识别为全屏。独立桌面中未用实际鼠标点击浏览器标题按钮。窗口状态规则参考 [WINDOWPLACEMENT](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-windowplacement)。
- 键盘路由覆盖 200 次快速按放、Alt 提前松开、重复按键、Win+Tab、Ctrl 组合键与旧会话结束消息。用隐藏窗口核对 `WM_CLOSE` 投递和进程身份。该项隔离测试不安装全局键盘钩子。Windows 钩子超时行为可参阅 [LowLevelKeyboardProc](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc)。

## 性能与界面

| CPU 回退绘制基准 | v49.7.1 | v50.0.0 |
|---|---:|---:|
| 每轮平均耗时的中位数 | 0.68 ms | 0.45 ms |
| 每轮最慢帧的中位数 | 1.92 ms | 1.93 ms |
| 所有轮次的单帧峰值 | 2.17 ms | 2.37 ms |

同机使用 release 优化，交替运行两个版本的 `genie_bench` 各 21 轮。每轮 60 帧，输入为 1024×640 测试纹理、1800×1100 窗口与 64×64 图标。平均耗时包括生成行坐标，最慢帧统计的是栅格化部分。平均值中位数降低约 34%，峰值没有同步改善。这是合成 CPU 路径基准，不能用于推算整机帧率、输入延迟或续航。

另核对了实际任务栏只读导入，测试机读取的 3 个固定项全部解析，含 1 个打包应用。Windows 版本、任务栏数据格式和特殊启动参数可能影响匹配。读不到固定列表时尝试传统快捷方式目录。图标缓存区分相同透明边框里的不同图案，后台刷新不保留已释放的应用图片。应用窗口、设置各页和切换器的示例图均由程序绘制。

**交互参考**采用 [macOS 的 Dock 设置](https://support.apple.com/en-me/guide/mac-help/mchlp1119/mac)中基础尺寸与放大分离的思路，参考 [AltTab](https://github.com/lwouis/alt-tab-macos) 的窗口操作、[AppSwitcherBar](https://github.com/adamecr/AppSwitcherBar) 的 Windows 固定项处理及 [Seelen UI](https://github.com/eythaann/Seelen-UI/issues/1686) 的多屏体验反馈。实现沿用本仓库的 Rust 和 Win32 渲染链。

## 发布包检查

- 常规测试通过 332 项（主程序 327 项，快捷键组件 5 项），0 项失败。另有 97 项按需运行的测试，覆盖真实桌面、网络、外设和特定用户环境。未批量执行会改变桌面、读取私人信息或依赖未连接设备的测试。
- 从按需测试中选择 15 项单独运行，全部通过。13 项覆盖隔离桌面的窗口、渲染、预览和快捷键连接，1 项为 CPU 动画基准，1 项用最终 ZIP 测试安装前检查和失败回滚。其余 82 项未计入本轮通过数。
- 离线指南在 320 至 1600 像素之间的 10 种宽度下检查了排版，实测壁纸收起、侧栏、切换和分组。日志示例仅返回允许的字段。用正确的 ZIP、修改单个字节的 ZIP 和截断包分别验证了校验结果。浏览器测试期间没有产生网络请求。
- `cargo clippy --all-targets --locked` 完成，无错误。仍有代码风格建议，包括固定长度切片遍历、字段初始化和参数数量。
- 静态链接的 Windows x64 便携包只有白名单指定的 12 个文件。实际解压后的 `--self-test` 通过，四个字体、图标字符和玻璃均正常。导入表未发现额外 VC 运行库依赖。
- 更新测试覆盖错误摘要、非法路径、意外条目、错误版本、文件锁、替换失败、启动失败与回滚。使用真实更新程序和模拟新旧可执行文件，在独立的中文路径下测试了进程交接。校验失败保留原文件，成功后 12 个文件与候选包一致，目录中的额外文件保留。更新器的失败与回滚测试仅针对测试目录。

## 复验命令

见 [README](../README.zh-CN.md) 的构建要求。正常测试不依赖登录账户。下列选定测试会用独立桌面、图形设备或只读的系统状态，Chrome 路径需要按安装位置调整。建议逐条执行。

```powershell
cargo test --locked -- --test-threads=1
cargo test --locked -- --include-ignored --test-threads=1 fly_settings::tests:: switcher:: note_editor:: pins:: apps_demo

$env:MACDOCK_STAGE_CYCLES = '64'
cargo test --release --locked stage_edge_regression -- --ignored --nocapture --test-threads=1
cargo test --release --locked render_regression:: -- --ignored --nocapture --test-threads=1
cargo test --release --locked hidden_d3d_ -- --ignored --nocapture --test-threads=1
$env:MACDOCK_TEST_CHROME = 'C:\Program Files\Google\Chrome\Application\chrome.exe'
cargo test --locked desktop_tests:: -- --ignored --nocapture --test-threads=1

cargo test --release --locked busy_painter_does_not_block_shortcut_health -- --ignored --nocapture
cargo test --release --locked nine_window_preview_buffers -- --ignored --nocapture
cargo test --release --locked genie_bench -- --ignored --nocapture --test-threads=1
$env:MACDOCK_TEST_PACKAGE = (Resolve-Path '.\dist\MacDock-V50.0.2-Windows-x64.zip').Path
cargo test --locked packaged_executable_passes_preflight_and_rollback -- --ignored
```

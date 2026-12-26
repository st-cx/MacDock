# MacDock v50.0.2 · Windows x64

## 窗口靠近图标时渐变虚化

点击程序坞图标收回窗口时，靠近图标的部分逐渐变柔、变淡。图标本身和远处的窗口内容保持清晰。窗口从图标展开时，细节按相反顺序恢复。连续点击改变方向，动画也会沿原来的进度返回。

- 底部、左侧和右侧都以当前图标中心为目标，跟随鼠标放大、弹跳和程序坞移动。
- Direct3D 11 使用现有纹理的缩小层级。CPU 回退只在落点附近处理五行像素，逐行更新。
- 保留原有动画时长、减弱动态效果和自动隐藏选项。此效果随原有收回动画启用。

## 玻璃和阴影

Rust 绘制代码按行处理画面，复用已算好的像素。1850 × 255 的合成面板在本次测试中使用约 282 KiB 的临时缓冲，原先约 1872 KiB。三轮测试里，单次模糊的中位耗时从约 7.8 毫秒降至 4.6 毫秒。数据只统计模糊步骤。窗口快照、驱动和动画仍可能临时占用更多内存。

## 使用与升级

1. 退出原先运行的 MacDock。下载并校验 Windows x64 ZIP，完整解压，保留 fonts 目录。以普通权限运行 macdock.exe。程序未签名。
2. v50 用户继续使用原来的配置、固定项和窗口切换偏好。需要查看切换面板时，点按 Tab 后继续按住 Alt，快速松开直接切换。管理员窗口兼容选项保持原设置。新安装时该选项默认关闭，开启后独立组件会在每次启动时向 Windows 请求管理员权限。
3. 台前调度开启后，单击窗口外露出的空白壁纸收起当前组，再点一次恢复。鼠标移至最左边缘中段，停一下即可浏览侧栏。随附离线指南有可操作的分组示例。

[中文说明](https://github.com/st-cx/MacDock/blob/v50.0.2/README.zh-CN.md) · [验证记录与限制](https://github.com/st-cx/MacDock/blob/v50.0.2/docs/QA.zh-CN.md) · [上一版](https://github.com/st-cx/MacDock/releases/tag/v50.0.1)

## English

The moving window now softens and fades gently near its live Dock icon. The effect works at the bottom and on either side, follows magnification and retraces the same path during a reversal. Direct3D 11 reuses the mip levels of the existing snapshot. The CPU fallback filters a small region at the destination. Glass and shadow rendering use a rolling row buffer to reduce temporary memory.

Quit the previous instance, verify the ZIP, extract the full unsigned package and run macdock.exe as a standard user. Existing v50 preferences and pinned apps carry over. Optional support for elevated windows remains off by default on new installations. When enabled, only the separate shortcut component requests elevation on startup.

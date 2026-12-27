# 在同一台 Windows 电脑上对比 v49.8 与当前分支

基线是上游 v49.8 的 `eba48d379a95b2007ab6ea69948ee22e8eabe61c`。[测量补丁](upstream-v49.8.diff)只为测试启用 Windows 桌面 API，并在 `#[cfg(test)]` 下追加隔离桌面、收纳动画和切换器测试。上游正式代码保持原样。当前分支已内置[动画测试](../../src/genie/comparison.rs)和[悬停测试](../../src/switcher/redraw_tests.rs)，只给上游副本打补丁。

## 运行

在启用 DWM 的 Windows 会话中，准备好 Git、Rust MSVC 工具链和 Windows SDK。从当前分支仓库根目录打开一个新的 PowerShell 窗口。下列命令把上游源码和测试配置放进临时目录。如果本地缺少基线提交，可先执行 `git fetch https://github.com/Yuniuy/MacDock.git eba48d379a95b2007ab6ea69948ee22e8eabe61c`。

```powershell
$fork = (Get-Location).Path
$patch = Join-Path $fork 'docs/benchmarks/upstream-v49.8.diff'
$base = 'eba48d379a95b2007ab6ea69948ee22e8eabe61c'
$tmp = Join-Path $env:TEMP ("macdock-bench-" + [guid]::NewGuid().ToString('N'))
$old = Join-Path $tmp 'v49.8'
$zip = Join-Path $tmp 'source.zip'
New-Item -ItemType Directory -Path $tmp | Out-Null
git archive --format=zip --output="$zip" $base
if ($LASTEXITCODE) { throw '无法导出基线提交' }
Expand-Archive -LiteralPath $zip -DestinationPath $old
git -C $old -c core.autocrlf=false apply --check --whitespace=error-all $patch
if ($LASTEXITCODE) { throw '补丁检查失败，请核对基线和 LF 换行' }
git -C $old -c core.autocrlf=false apply $patch
if ($LASTEXITCODE) { throw '补丁未应用' }

function Invoke-MacDockComparison([string]$Repo, [int]$Cpu) {
    $env:MD_BENCH_CPU = "$Cpu"
    $env:APPDATA = Join-Path $tmp "roaming-$(Split-Path $Repo -Leaf)"
    $env:LOCALAPPDATA = Join-Path $tmp "local-$(Split-Path $Repo -Leaf)"
    New-Item -ItemType Directory -Force -Path $env:APPDATA,$env:LOCALAPPDATA | Out-Null
    $filters = @('compare_genie_native_motion')
    if (!$Cpu) { $filters += 'compare_switcher_native_motion' }
    Write-Host "$Repo MD_BENCH_CPU=$Cpu"
    $manifest = Join-Path $Repo 'Cargo.toml'
    cargo test --manifest-path $manifest --release --locked --bin macdock -- --ignored --test-threads=1 --nocapture @filters
    if ($LASTEXITCODE) { throw '测试失败，本轮数据无效' }
}
foreach ($cpu in 0,1) {
    Invoke-MacDockComparison $old $cpu
    Invoke-MacDockComparison $fork $cpu
}
```

首次运行包括编译。正式对比时重复最后的循环，交替调换两边的顺序，保持刷新率、缩放、电源模式和后台负载相同。两边串行运行。记录 `git rev-parse HEAD`、`rustc -V`、屏幕和显卡信息。测试只在非输入桌面创建合成窗口，隔离失败即停止。结束后关闭该 PowerShell 窗口即可还原环境变量。

## 读数

每个时间字段的单位都是微秒。保留原始输出，逐轮比较同一路径、同一方向、同一负载。首次初始化和后续复用分开统计。

- `MDGESTURE` 依次输出轮次、GPU 标记、启动耗时、首次推进耗时、未推进帧数、采样帧数、帧间隔的 P50/P95/最大值、单次 `frame()` 耗时的 P50/P95/最大值。两边都使用 1680 × 960 合成图和 68 × 68 底部图标，共 10 轮，偶数轮收下、奇数轮还原。GPU 和强制 CPU 分开运行，路径不匹配会触发断言。首次推进从调用 `play()` 之前计到动画时间首次大于零。帧间隔包含 `DwmFlush()` 等待，单次帧耗时不含该等待。统计截至动画抵达，排除末尾淡出。
- `MDHOVER` 依次输出图标数、缩放、采样数、P50/P95/P99/最大值及 `immediate`。两组分别为 16 项、150% 缩放、格宽 90 和 24 项、200% 缩放、格宽 73.25，格宽按缩放前计。每次跨 7 格，预热一圈后测 400 次。两边开启滑动，计时从命中判断到选中并提交一次绘制。上游在 `select()` 内绘制，当前分支显式调用 `render()`。`immediate` 只统计提交后高亮与目标相差不超过 0.5 像素的次数，不能衡量交互延迟。

测试没有发送实际鼠标或键盘事件，也没有抓取用户画面、切换真实应用或等待浏览器恢复。读数只描述上述调用和计时范围，不能推算端到端输入延迟、实际屏幕帧率、内存占用或游戏兼容性。

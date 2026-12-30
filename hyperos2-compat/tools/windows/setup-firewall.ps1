# MiConnectLite - Windows 网络放行脚本
#
# 以管理员身份运行一次即可：
#   powershell -ExecutionPolicy Bypass -File tools\windows\setup-firewall.ps1
#
# 作用：
#   1. 把 Wi-Fi/以太网从「公用网络」切换为「专用网络」（公用网络会拦掉入站发现）
#   2. 放行 mcl.exe / MiConnectLite.exe 的入站连接
#   3. 放行 mDNS 的 UDP 5353
#   4. 放行 KCP / Express / 剪贴板通道使用的动态端口段

$ErrorActionPreference = 'Stop'

$repoRoot = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$log = Join-Path $env:TEMP 'mcl-firewall-setup.log'
function W($m) { $m | Tee-Object -FilePath $log -Append }

W "=== MiConnectLite 网络放行 ==="
W "仓库: $repoRoot"

# 1. 切换当前活动网络为专用
Get-NetConnectionProfile | ForEach-Object {
    if ($_.NetworkCategory -ne 'Private' -and $_.IPv4Connectivity -ne 'NoTraffic') {
        try {
            Set-NetConnectionProfile -InterfaceAlias $_.InterfaceAlias -NetworkCategory Private
            W "[OK] $($_.InterfaceAlias) ($($_.Name)) 已切换为专用网络"
        } catch {
            W "[警告] $($_.InterfaceAlias) 切换失败: $_"
        }
    } else {
        W "[跳过] $($_.InterfaceAlias) 已是专用网络或未连接"
    }
}

# 2. 放行程序入站
$exes = @(
    (Join-Path $repoRoot 'target\release\mcl.exe'),
    'C:\mcl-windows-target\release\MiConnectLite.exe',
    'C:\mcl-windows-target\debug\MiConnectLite.exe',
    (Join-Path $repoRoot 'apps\desktop-gpui\target\release\MiConnectLite.exe'),
    (Join-Path $repoRoot 'apps\desktop-gpui\target\debug\MiConnectLite.exe')
) | Select-Object -Unique
$i = 0
foreach ($exe in $exes) {
    if (Test-Path $exe) {
        $name = "MiConnectLiteWindows-exe-$i"
        Remove-NetFirewallRule -DisplayName $name -ErrorAction SilentlyContinue
        New-NetFirewallRule -DisplayName $name -Direction Inbound -Program $exe -Action Allow -Profile Any -Enabled True | Out-Null
        W "[OK] 已放行: $exe"
        $i++
    }
}
if ($i -eq 0) { W "[警告] 未找到 MiConnectLite.exe 或 mcl.exe，请先完成 Windows 构建" }

# 3. mDNS
Remove-NetFirewallRule -DisplayName "MiConnectLiteWindows-mDNS" -ErrorAction SilentlyContinue
New-NetFirewallRule -DisplayName "MiConnectLiteWindows-mDNS" -Direction Inbound -Protocol UDP -LocalPort 5353 -Action Allow -Profile Any -Enabled True | Out-Null
W "[OK] 已放行 UDP 5353 (mDNS)"

# 4. 动态端口段（KCP / Express / 二级通道）
Remove-NetFirewallRule -DisplayName "MiConnectLiteWindows-dynamic" -ErrorAction SilentlyContinue
Remove-NetFirewallRule -DisplayName "MiConnectLiteWindows-dynamic-tcp" -ErrorAction SilentlyContinue
New-NetFirewallRule -DisplayName "MiConnectLiteWindows-dynamic" -Direction Inbound -Protocol UDP -LocalPort 1024-65535 -Action Allow -Profile Private -Enabled True | Out-Null
New-NetFirewallRule -DisplayName "MiConnectLiteWindows-dynamic-tcp" -Direction Inbound -Protocol TCP -LocalPort 1024-65535 -Action Allow -Profile Private -Enabled True | Out-Null
W "[OK] 已放行动态端口段 (UDP+TCP, 专用网络)"

W "=== 完成 ==="
Write-Host ""
Write-Host "下一步：重新启动 MiConnectLite，然后手机打开小米互传发送文件。" -ForegroundColor Green

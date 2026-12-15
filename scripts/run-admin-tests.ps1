#requires -Version 5.1
<#
RBoot 管理员级测试（VHD / NVRAM 只读 / 系统盘只读）。
用法（普通终端运行即可，会弹一次 UAC；或从管理员 PowerShell 直接运行）：
  powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\run-admin-tests.ps1
可选参数：
  -Iso <path>    Windows ISO（默认使用 Downloads 下的 Win10 22H2）
  -KeepVhd       测试后保留 D:\RBootTest\rboot-e2e.vhdx，便于排查
  -SkipGpt      跳过 GPT 制作/格式化复测
本脚本只操作新创建的 VHD 与只读系统信息；不会写系统盘、物理 U 盘或 NVRAM。
结果写入 target\admin-tests.log。
#>
param(
  [string]$Iso = "$env:USERPROFILE\Downloads\Win10_22H2_Chinese_Simplified_x64v1.iso",
  [string]$Vhd = 'D:\RBootTest\rboot-e2e.vhdx',
  [switch]$KeepVhd,
  [switch]$SkipGpt
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$log = Join-Path $repo 'target\admin-tests.log'
function Test-IsAdmin {
  $id = [Security.Principal.WindowsIdentity]::GetCurrent()
  (New-Object Security.Principal.WindowsPrincipal($id)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}
if (-not (Test-IsAdmin)) {
  Write-Host '需要管理员权限：正在请求 UAC…'
  $argLine = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -Iso `"$Iso`" -Vhd `"$Vhd`""
  if ($KeepVhd) { $argLine += ' -KeepVhd' }
  if ($SkipGpt) { $argLine += ' -SkipGpt' }
  $p = Start-Process powershell.exe -Verb RunAs -ArgumentList $argLine -PassThru -Wait
  exit $p.ExitCode
}
New-Item -ItemType Directory -Force (Join-Path $repo 'target') | Out-Null
Start-Transcript -Path $log -Force | Out-Null
$failed = $false
$vhdAttached = $false
$vs = 'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\Common7\Tools\VsDevCmd.bat'
function Invoke-CargoTest([string]$filter, [string]$label) {
  Write-Host "=== [$label] cargo test $filter (--ignored --nocapture) ==="
  $cmd = "call `"$vs`" -arch=amd64 -host_arch=amd64 >nul && cd /d `"$repo`" && cargo test --locked $filter -- --ignored --nocapture"
  & cmd.exe /d /c $cmd
  $code = $LASTEXITCODE
  if ($code -ne 0) { Write-Host "!!! [$label] FAILED exit=$code"; $script:failed = $true } else { Write-Host "--- [$label] OK" }
}
function Invoke-Diskpart([string]$scriptText) {
  $f = Join-Path $env:TEMP 'rboot-admin-dp.txt'
  [IO.File]::WriteAllText($f, ($scriptText -replace "`r?`n", "`r`n"), [Text.Encoding]::ASCII)
  $out = & diskpart.exe /s $f 2>&1 | Out-String
  Write-Host $out
  if ($LASTEXITCODE -ne 0) { throw "diskpart 失败 exit=$LASTEXITCODE" }
}
try {
  Write-Host "repo=$repo"
  Write-Host "ISO=$Iso"
  Write-Host "VHD=$Vhd"
  if (-not (Test-Path $Iso)) { throw "找不到 ISO：$Iso" }
  $isoSize = (Get-Item $Iso).Length
  Write-Host ("ISO size = {0:N2} GB" -f ($isoSize / 1GB))

  # 清理旧的同名 VHD（只在 D:\RBootTest 下）
  $vhdDir = Split-Path -Parent $Vhd
  New-Item -ItemType Directory -Force $vhdDir | Out-Null
  if (Test-Path $Vhd) {
    try { Invoke-Diskpart "select vdisk file=`"$Vhd`"`ndetach vdisk`nexit" } catch { }
    Remove-Item $Vhd -Force -ErrorAction SilentlyContinue
  }
  # Win32_DiskDrive 的 Model 在中文系统上是“Microsoft 虚拟磁盘”，Get-Disk 的 FriendlyName
  # 才是稳定的 "Msft Virtual Disk"；改用 Get-Disk 并通过 BusType 校验，避免误选物理盘。
  $before = @(Get-Disk | ForEach-Object { [int]$_.Number })
  Write-Host "existing disk indexes: $($before -join ',')"
  Write-Host '=== create & attach 16 GB dynamic VHDX ==='
  Invoke-Diskpart "create vdisk file=`"$Vhd`" maximum=16384 type=expandable`nselect vdisk file=`"$Vhd`"`nattach vdisk`nexit"
  $vhdAttached = $true
  $newDisk = $null
  for ($i = 0; $i -lt 30; $i++) {
    Start-Sleep -Milliseconds 700
    $all = Get-Disk
    $newDisk = $all | Where-Object {
      $_.Number -notin $before -and ($_.BusType -eq 'File Backed Virtual' -or $_.FriendlyName -match 'Virtual|虚拟')
    } | Select-Object -First 1
    if ($newDisk) { break }
  }
  if (-not $newDisk) { throw '未发现新挂载的 Microsoft 虚拟磁盘' }
  $no = [uint32]$newDisk.Number
  $size = [uint64]$newDisk.Size
  Write-Host "VHD disk=$no friendly=$($newDisk.FriendlyName) bus=$($newDisk.BusType) size=$([math]::Round($size/1GB,2)) GB"
  if ($newDisk.FriendlyName -notmatch 'Virtual|虚拟') { throw '目标不是 Microsoft 虚拟磁盘，拒绝继续' }
  if ($size -lt 10GB -or $size -gt 32GB) { throw "VHD 大小异常（$size），拒绝继续" }
  $env:RBOOT_ALLOW_VHD = '1'
  $env:RBOOT_TEST_DISK = "$no"
  $env:RBOOT_TEST_ISO = $Iso
  Remove-Item Env:RBOOT_TEST_SCHEME -ErrorAction SilentlyContinue
  Remove-Item Env:RBOOT_TEST_FS -ErrorAction SilentlyContinue
  Remove-Item Env:RBOOT_TEST_LETTER -ErrorAction SilentlyContinue
  Remove-Item Env:RBOOT_TEST_FILE_LIMIT -ErrorAction SilentlyContinue
  Remove-Item Env:RBOOT_TEST_PART_BYTES -ErrorAction SilentlyContinue
  $env:RBOOT_TEST_UNATTEND = '1'
  $env:RBOOT_TEST_TWEAKS = '1'

  # 1) 启动盘制作（MBR/Legacy）+ unattend 写入
  Invoke-CargoTest 'e2e_vhd' 'e2e_vhd MBR + unattend'
  # 2) 已有启动盘注入
  Invoke-CargoTest 'e2e_inject' 'e2e_inject'
  # 3) GPT/UEFI 制作
  if (-not $SkipGpt) {
    $env:RBOOT_TEST_SCHEME = 'gpt'
    Invoke-CargoTest 'e2e_vhd' 'e2e_vhd GPT + unattend'
    Remove-Item Env:RBOOT_TEST_SCHEME -ErrorAction SilentlyContinue
  }
  Remove-Item Env:RBOOT_TEST_UNATTEND -ErrorAction SilentlyContinue
  Remove-Item Env:RBOOT_TEST_TWEAKS -ErrorAction SilentlyContinue

  # 4) 整盘格式化（NTFS / FAT32 / exFAT）
  $env:RBOOT_TEST_FS = 'ntfs'
  Invoke-CargoTest 'formatter::tests::fmt_vhd' 'fmt_vhd NTFS'
  $env:RBOOT_TEST_FS = 'fat32'
  $env:RBOOT_TEST_SCHEME = 'mbr'
  Invoke-CargoTest 'formatter::tests::fmt_vhd' 'fmt_vhd FAT32 MBR'
  $env:RBOOT_TEST_FS = 'exfat'
  $env:RBOOT_TEST_SCHEME = 'gpt'
  Invoke-CargoTest 'formatter::tests::fmt_vhd' 'fmt_vhd exFAT GPT'
  Remove-Item Env:RBOOT_TEST_FS -ErrorAction SilentlyContinue
  Remove-Item Env:RBOOT_TEST_SCHEME -ErrorAction SilentlyContinue

  # 5) 管理员只读 / 系统盘检测（不会写 NVRAM 或系统盘）
  Remove-Item Env:RBOOT_ALLOW_VHD -ErrorAction SilentlyContinue
  Remove-Item Env:RBOOT_TEST_DISK -ErrorAction SilentlyContinue
  Invoke-CargoTest 'reboot::tests::live_readonly' 'reboot live_readonly (NVRAM read only)'
  Invoke-CargoTest 'diskinfo::tests::live_diskinfo' 'diskinfo live_diskinfo (read only)'
  Invoke-CargoTest 'diskinfo::tests::live_guard_files' 'diskinfo live_guard_files (writes target only)'
  Invoke-CargoTest 'usb::tests::live_enumerate' 'usb live_enumerate (read only)'
} catch {
  $failed = $true
  Write-Host "!!! 管理员测试编排失败：$($_.Exception.Message)"
} finally {
  try {
    if ($vhdAttached) {
      Write-Host '=== detach VHD ==='
      Invoke-Diskpart "select vdisk file=`"$Vhd`"`ndetach vdisk`nexit"
    }
  } catch { Write-Host "detach failed: $($_.Exception.Message)" }
  try {
    if (-not $KeepVhd -and (Test-Path $Vhd)) { Remove-Item $Vhd -Force -ErrorAction SilentlyContinue; Write-Host "removed $Vhd" }
    elseif (Test-Path $Vhd) { Write-Host "kept $Vhd" }
  } catch { Write-Host "cleanup failed: $($_.Exception.Message)" }
  try { Stop-Transcript | Out-Null } catch { }
}
Write-Host "=== ADMIN TESTS RESULT: $(if ($failed) { 'FAILED' } else { 'ALL OK' }) ==="
exit $(if ($failed) { 1 } else { 0 })

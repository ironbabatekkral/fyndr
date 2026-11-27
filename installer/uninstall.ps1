# Fyndr uninstaller (per-user).
param([switch]$KeepIndex)
$ErrorActionPreference = 'Continue'

$dir = Join-Path $env:LOCALAPPDATA 'Programs\Fyndr'
Get-Process -Name 'fyndr', 'fyndr-gui' -ErrorAction SilentlyContinue | Stop-Process -Force

# PATH
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
$cur = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
$parts = @($cur -split ';' | Where-Object { $_ -and ($_ -ne $dir) })
$key.SetValue('Path', ($parts -join ';'), 'ExpandString')
$key.Close()

# Shortcuts, autostart, uninstall entry
foreach ($folder in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))) {
    Remove-Item -LiteralPath (Join-Path $folder 'Fyndr.lnk') -Force -ErrorAction SilentlyContinue
}
Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'Fyndr' -ErrorAction SilentlyContinue
Remove-Item -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Fyndr' -Recurse -Force -ErrorAction SilentlyContinue

# AI agent skill copies installed by setup
foreach ($root in @('.omp\agent\skills', '.agents\skills', '.claude\skills')) {
    $skillDir = Join-Path (Join-Path $HOME $root) 'fyndr'
    if (Test-Path (Join-Path $skillDir 'SKILL.md')) {
        Remove-Item -LiteralPath $skillDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# Index data
if (-not $KeepIndex) {
    Remove-Item -LiteralPath (Join-Path $env:LOCALAPPDATA 'fyndr') -Recurse -Force -ErrorAction SilentlyContinue
}

# This script lives inside $dir, so remove the folder from a detached helper after we exit.
Start-Process -FilePath 'cmd.exe' -WindowStyle Hidden -ArgumentList '/c', "ping -n 3 127.0.0.1 >nul & rmdir /s /q `"$dir`""
Write-Output 'Fyndr uninstalled.'

# Fyndr installer (per-user, no admin needed).
#   - copies fyndr.exe / fyndr-gui.exe to %LOCALAPPDATA%\Programs\Fyndr
#   - adds that folder to the user PATH
#   - creates Desktop + Start Menu shortcuts
#   - starts the background index watcher at logon (skip with -NoAutostart)
#   - installs the AI-agent skill for agents whose skills folder exists
param(
    [switch]$NoAutostart,
    [switch]$Quiet
)
$ErrorActionPreference = 'Stop'

$src = $PSScriptRoot
$dir = Join-Path $env:LOCALAPPDATA 'Programs\Fyndr'

function Find-Source([string]$name) {
    $p = Join-Path $src $name
    if (Test-Path $p) { return $p }
    throw "Missing file next to installer: $name"
}

# Stop running instances so the exes can be replaced.
Get-Process -Name 'fyndr', 'fyndr-gui' -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 600

New-Item -ItemType Directory -Force -Path $dir | Out-Null
foreach ($f in 'fyndr.exe', 'fyndr-gui.exe', 'uninstall.ps1') {
    Copy-Item -LiteralPath (Find-Source $f) -Destination (Join-Path $dir $f) -Force
}
$vbs = Join-Path $dir 'fyndr-watch.vbs'
Set-Content -LiteralPath $vbs -Encoding ASCII -Value @(
    'Set sh = CreateObject("WScript.Shell")',
    ('sh.Run """' + $dir + '\fyndr.exe"" watch", 0, False')
)

# --- PATH (user scope) ---
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
$cur = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
$parts = @($cur -split ';' | Where-Object { $_ })
if ($parts -notcontains $dir) {
    $key.SetValue('Path', (($parts + $dir) -join ';'), 'ExpandString')
}
$key.Close()
Add-Type -Namespace Win32 -Name Native -MemberDefinition '[DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Auto)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint flags, uint timeout, out UIntPtr result);'
$res = [UIntPtr]::Zero
[void][Win32.Native]::SendMessageTimeout([IntPtr]0xffff, 0x1A, [UIntPtr]::Zero, 'Environment', 2, 5000, [ref]$res)

# --- Shortcuts ---
$ws = New-Object -ComObject WScript.Shell
$gui = Join-Path $dir 'fyndr-gui.exe'
foreach ($folder in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))) {
    $lnk = $ws.CreateShortcut((Join-Path $folder 'Fyndr.lnk'))
    $lnk.TargetPath = $gui
    $lnk.WorkingDirectory = $dir
    $lnk.IconLocation = "$gui,0"
    $lnk.Description = 'Fyndr - instant file search'
    $lnk.Save()
}

# --- Autostart watcher ---
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if ($NoAutostart) {
    Remove-ItemProperty -Path $run -Name 'Fyndr' -ErrorAction SilentlyContinue
} else {
    Set-ItemProperty -Path $run -Name 'Fyndr' -Value "wscript.exe //B `"$vbs`""
}

# --- Add/Remove Programs entry ---
$version = (& (Join-Path $dir 'fyndr.exe') --version) -replace '^fyndr\s+', ''
$uk = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Fyndr'
New-Item -Path $uk -Force | Out-Null
$props = @{
    DisplayName     = 'Fyndr'
    DisplayVersion  = $version
    Publisher       = 'ironbabatekkral'
    InstallLocation = $dir
    DisplayIcon     = $gui
    UninstallString = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$dir\uninstall.ps1`""
}
foreach ($k in $props.Keys) { Set-ItemProperty -Path $uk -Name $k -Value $props[$k] }
Set-ItemProperty -Path $uk -Name 'NoModify' -Value 1 -Type DWord
Set-ItemProperty -Path $uk -Name 'NoRepair' -Value 1 -Type DWord

# --- AI agent skill ---
$skill = @((Join-Path $src 'SKILL.md'), (Join-Path $src 'skills\fyndr\SKILL.md')) | Where-Object { Test-Path $_ } | Select-Object -First 1
$agentSkillRoots = @(
    (Join-Path $HOME '.omp\agent\skills'),
    (Join-Path $HOME '.agents\skills'),
    (Join-Path $HOME '.claude\skills')
)
$installedSkills = @()
if ($skill) {
    foreach ($root in $agentSkillRoots) {
        if (Test-Path (Split-Path $root -Parent)) {
            $target = Join-Path $root 'fyndr'
            New-Item -ItemType Directory -Force -Path $target | Out-Null
            Copy-Item -LiteralPath $skill -Destination (Join-Path $target 'SKILL.md') -Force
            $installedSkills += $target
        }
    }
}

# --- Start watcher now (builds the index on first run, then keeps it fresh) ---
if (-not $NoAutostart) {
    Start-Process -FilePath 'wscript.exe' -ArgumentList '//B', "`"$vbs`"" -WindowStyle Hidden
}

$msg = "Fyndr $version installed to:`n$dir`n`n" +
    "- Open a NEW terminal and run: fyndr search report`n" +
    "- Desktop shortcut: Fyndr`n" +
    $(if ($NoAutostart) { '' } else { "- The first index (about 30 s) is being built in the background.`n" }) +
    $(if ($installedSkills.Count) { "- AI skill installed: " + ($installedSkills -join ', ') } else { '' })
if ($Quiet) {
    Write-Output $msg
} else {
    Add-Type -AssemblyName System.Windows.Forms
    [void][System.Windows.Forms.MessageBox]::Show($msg, 'Fyndr Setup', 'OK', 'Information')
}

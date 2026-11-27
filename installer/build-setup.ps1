# Builds dist\Fyndr-Setup.exe (self-extracting installer, uses Windows' built-in IExpress)
# and dist\fyndr-windows-x64.zip (portable). Run from the repo root after `cargo build --release`.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$rel = Join-Path $root 'target\release'
$dist = Join-Path $root 'dist'
$stage = Join-Path $env:TEMP 'fyndr-setup-stage'

foreach ($f in 'fyndr.exe', 'fyndr-gui.exe') {
    if (-not (Test-Path (Join-Path $rel $f))) { throw "Build first: cargo build --release (missing $f)" }
}
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage, $dist | Out-Null
Copy-Item (Join-Path $rel 'fyndr.exe'), (Join-Path $rel 'fyndr-gui.exe') $stage
Copy-Item (Join-Path $PSScriptRoot 'install.ps1'), (Join-Path $PSScriptRoot 'uninstall.ps1') $stage
Copy-Item (Join-Path $root 'skills\fyndr\SKILL.md') $stage

$files = Get-ChildItem $stage -File | Select-Object -ExpandProperty Name
$target = Join-Path $dist 'Fyndr-Setup.exe'
Remove-Item $target -ErrorAction SilentlyContinue

$sed = New-Object System.Collections.Generic.List[string]
$sed.Add('[Version]'); $sed.Add('Class=IEXPRESS'); $sed.Add('SEDVersion=3')
$sed.Add('[Options]')
foreach ($l in 'PackagePurpose=InstallApp', 'ShowInstallProgramWindow=0', 'HideExtractAnimation=1', 'UseLongFileName=1',
    'InsideCompressed=0', 'CAB_FixedSize=0', 'CAB_ResvCodeSigning=0', 'RebootMode=N',
    'InstallPrompt=%InstallPrompt%', 'DisplayLicense=%DisplayLicense%', 'FinishMessage=%FinishMessage%',
    'TargetName=%TargetName%', 'FriendlyName=%FriendlyName%', 'AppLaunched=%AppLaunched%',
    'PostInstallCmd=%PostInstallCmd%', 'AdminQuietInstCmd=%AdminQuietInstCmd%', 'UserQuietInstCmd=%UserQuietInstCmd%',
    'SourceFiles=SourceFiles') { $sed.Add($l) }
$sed.Add('[Strings]')
$sed.Add('InstallPrompt='); $sed.Add('DisplayLicense='); $sed.Add('FinishMessage=')
$sed.Add("TargetName=$target")
$sed.Add('FriendlyName=Fyndr Setup')
$sed.Add('AppLaunched=cmd /c powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File install.ps1')
$sed.Add('PostInstallCmd=<None>'); $sed.Add('AdminQuietInstCmd='); $sed.Add('UserQuietInstCmd=')
for ($i = 0; $i -lt $files.Count; $i++) { $sed.Add("FILE$i=""$($files[$i])""") }
$sed.Add('[SourceFiles]'); $sed.Add("SourceFiles0=$stage\")
$sed.Add('[SourceFiles0]')
for ($i = 0; $i -lt $files.Count; $i++) { $sed.Add("%FILE$i%=") }
$sedPath = Join-Path $stage 'setup.sed'
Set-Content -LiteralPath $sedPath -Value $sed -Encoding ASCII

& "$env:WINDIR\System32\iexpress.exe" /N /Q $sedPath
# IExpress returns before the file is fully written; wait for it.
for ($i = 0; $i -lt 60 -and -not (Test-Path $target); $i++) { Start-Sleep -Milliseconds 500 }
if (-not (Test-Path $target)) { throw 'IExpress did not produce Fyndr-Setup.exe' }

$zip = Join-Path $dist 'fyndr-windows-x64.zip'
Remove-Item $zip -ErrorAction SilentlyContinue
Compress-Archive -Path (Join-Path $stage 'fyndr.exe'), (Join-Path $stage 'fyndr-gui.exe') -DestinationPath $zip
Get-ChildItem $dist | Select-Object Name, Length

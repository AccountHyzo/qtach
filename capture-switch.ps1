# Captures USB traffic until the JBL Quantum 650 dongle (0ecb:2125) switches from its
# single-stream layout (HID on MI_03) to the dual Game+Chat layout (HID on MI_05).
# On Windows the dongle starts single-stream and was seen switching about 3 minutes after plug-in
# (2026-11-30 15:05:20) with no unplug in between. This records whatever triggers that switch.
#
# While it runs: turn the headset off and on, open QuantumENGINE, click through the Q650 pages.
param([int]$TimeoutSeconds = 300, [int]$AfterSeconds = 10)

$cmd = 'C:\Program Files\USBPcap\USBPcapCMD.exe'
$out = Join-Path $PSScriptRoot ('captures_switch\' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory -Force $out | Out-Null
$timeline = Join-Path $out 'timeline.txt'

function Write-Event([string]$msg) {
  $line = '{0:HH:mm:ss.fff}  {1}' -f (Get-Date), $msg
  $line; Add-Content -Path $timeline -Value $line -Encoding utf8
}

function Get-Layout {
  $ifs = Get-CimInstance Win32_PnPEntity -Filter "DeviceID LIKE 'USB\\VID_0ECB&PID_2125&MI_%'" |
    ForEach-Object { if ($_.DeviceID -match 'MI_(\d\d)') { $Matches[1] } } | Sort-Object -Unique
  if (-not $ifs) { 'absent' } elseif ($ifs -contains '05') { 'dual (' + ($ifs -join ',') + ')' } else { 'single (' + ($ifs -join ',') + ')' }
}

$hubs = & $cmd --extcap-interfaces | Select-String -Pattern 'value=(\\\\\.\\USBPcap\d+)' | ForEach-Object { $_.Matches[0].Groups[1].Value }
if (-not $hubs) { Write-Error 'No USBPcap interfaces. Driver not loaded yet (reboot needed?).'; exit 1 }

# One USBPcapCMD per root hub. It needs admin, so this triggers one UAC prompt per hub.
$procs = foreach ($h in $hubs) {
  $n = $h -replace '.*\\', ''
  Start-Process -FilePath $cmd -ArgumentList @('-d', $h, '-o', (Join-Path $out "$n.pcap"), '-A', '-s', '65535') -Verb RunAs -WindowStyle Hidden -PassThru
}
Start-Sleep 2
Write-Event "capturing on $($hubs -join ', ') -> $out"

$layout = Get-Layout
Write-Event "layout: $layout"
Write-Event 'Now: turn the headset OFF and ON, open QuantumENGINE, click through the Q650 pages.'

$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
$switched = $false
while ((Get-Date) -lt $deadline) {
  Start-Sleep -Milliseconds 500
  $now = Get-Layout
  if ($now -ne $layout) {
    Write-Event "layout: $layout -> $now"
    $layout = $now
    if ($now -like 'dual*') { $switched = $true; break }
  }
}
if ($switched) { Write-Event "switched to dual; capturing $AfterSeconds s more"; Start-Sleep $AfterSeconds }
else { Write-Event "no switch to dual within $TimeoutSeconds s" }

# USBPcapCMD is elevated, so stopping it needs elevation as well.
$ids = ($procs | ForEach-Object { $_.Id }) -join ','
Start-Process powershell -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList "-NoProfile -Command Stop-Process -Id $ids -Force"
Write-Event 'stopped'
Get-ChildItem $out | Select-Object Name, Length

# Captures USB traffic while you change QuantumENGINE settings one at a time, with a typed
# timeline so each change can be matched to its HID packets. See docs/CAPTURE-EQ-RGB.md.
#
# Usage: .\capture-settings.ps1 [-Name eq]
# While it runs: type a label for the change you are about to make (e.g. "E2 1kHz +12"), press
# Enter, make that ONE change in QuantumENGINE, wait ~3 s, then type the next label.
# Type "q" + Enter to stop.
param([string]$Name = 'settings')

$cmd = 'C:\Program Files\USBPcap\USBPcapCMD.exe'
$out = Join-Path $PSScriptRoot ('captures_settings\' + (Get-Date -Format 'yyyyMMdd-HHmmss') + "-$Name")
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
Write-Event "layout: $(Get-Layout)"
Write-Event 'baseline: idle, no changes for 10 s'
Start-Sleep 10

try {
  while ($true) {
    $label = Read-Host 'next change (q = stop)'
    if ($label -eq 'q') { break }
    if ($label) { Write-Event $label }
  }
} finally {
  # USBPcapCMD is elevated, so stopping it needs elevation as well.
  Start-Sleep 3
  $ids = ($procs | ForEach-Object { $_.Id }) -join ','
  Start-Process powershell -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList "-NoProfile -Command Stop-Process -Id $ids -Force"
  Write-Event 'stopped'
  Get-ChildItem $out | Select-Object Name, Length
}

# Captures USB traffic on every root hub while Quantum Engine restarts,
# so we can see the exact HID requests it sends to the JBL Quantum 650 dongle (0ecb:2125).
param([int]$Seconds = 40)

$cmd = 'C:\Program Files\USBPcap\USBPcapCMD.exe'
$qe  = 'C:\Program Files\JBL\QuantumENGINE\QuantumEngine.exe'
$out = Join-Path $PSScriptRoot 'captures'
New-Item -ItemType Directory -Force $out | Out-Null

$hubs = & $cmd --extcap-interfaces | Select-String -Pattern 'value=(\\\\\.\\USBPcap\d+)' | ForEach-Object { $_.Matches[0].Groups[1].Value }
if (-not $hubs) { Write-Error 'No USBPcap interfaces. Driver not loaded yet (reboot needed?).'; exit 1 }
"Root hubs: $($hubs -join ', ')"

# One USBPcapCMD per root hub. It needs admin, so this triggers a UAC prompt.
$procs = foreach ($h in $hubs) {
  $n = $h -replace '.*\\', ''
  Start-Process -FilePath $cmd -ArgumentList @('-d', $h, '-o', (Join-Path $out "$n.pcap"), '-A', '-s', '65535') -Verb RunAs -WindowStyle Hidden -PassThru
}
Start-Sleep 3

"Restarting QuantumService and Quantum Engine..."
Get-Process QuantumEngine, QuantumOSC -ErrorAction SilentlyContinue | Stop-Process -Force
# The background service owns the device and runs its init/subscribe sequence on start.
Start-Process powershell -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList '-NoProfile -Command Restart-Service QuantumService -Force'
Start-Sleep 3
Start-Process $qe

"Capturing for $Seconds s. Turning the headset OFF and back ON during this window helps too."
Start-Sleep $Seconds

# USBPcapCMD is elevated, so stopping it needs elevation as well.
$ids = ($procs | ForEach-Object { $_.Id }) -join ','
Start-Process powershell -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList "-NoProfile -Command Stop-Process -Id $ids -Force"
Get-ChildItem $out -Filter *.pcap | Select-Object Name, Length

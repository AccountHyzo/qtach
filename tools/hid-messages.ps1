# Reassembles the vendor HID protocol (docs/PROTOCOL.md "Frame") from a USBPcap capture on Windows,
# without Python: host SETs (feature report 0x88) and headset reports (input report 0x86).
# Prints one line per complete message: time, direction, op, cmd, data hex. Keepalives are dropped.
# Usage: .\tools\hid-messages.ps1 -Pcap captures_settings\...\USBPcap3.pcap [-Json out.json]
param([Parameter(Mandatory)][string]$Pcap, [string]$Json = '')

$ts = 'C:\Program Files\Wireshark\tshark.exe'
$ops = @{ 1 = 'GET'; 2 = 'SET'; 3 = 'NOTIFY'; 4 = 'KEEPALIVE' }
$pending = @{}   # dir -> @{ parts = list; n = nparts }
$out = New-Object System.Collections.Generic.List[object]

function ConvertFrom-Hex([string]$h) {
  $h = $h -replace '[^0-9a-fA-F]', ''
  $b = New-Object byte[] ($h.Length / 2)
  for ($i = 0; $i -lt $b.Length; $i++) { $b[$i] = [Convert]::ToByte($h.Substring($i * 2, 2), 16) }
  ,$b
}

# usb.data_fragment = SET_REPORT payload (host -> device); usb.capdata = interrupt IN payload.
& $ts -r $Pcap -Y 'usb.data_fragment[0:3] == 88:00:dd or usb.capdata[0:3] == 86:00:dd' `
  -T fields -E separator='|' -e frame.time_epoch -e usb.data_fragment -e usb.capdata 2>$null | ForEach-Object {
  $f = $_ -split '\|'
  $hex = if ($f[1]) { $f[1] } else { $f[2] }
  $b = ConvertFrom-Hex $hex
  if ($b.Length -lt 9) { return }
  $dir = if ($b[0] -eq 0x88) { 'H>D' } else { 'D>H' }
  $op = $b[3]; $nparts = $b[5]; $part = $b[6]; $len = $b[7] + 256 * $b[8]
  if ($op -eq 4) { return }
  $payload = $b[9..([Math]::Min(8 + $len, $b.Length - 1))]
  $key = "$dir/$op"
  if ($part -eq 0) { $pending[$key] = @{ data = New-Object System.Collections.Generic.List[byte]; t = [double]$f[0] } }
  if (-not $pending.ContainsKey($key)) { return }
  if ($len -gt 0) { $pending[$key].data.AddRange([byte[]]$payload) }
  if ($part -ne $nparts - 1) { return }

  $d = $pending[$key].data.ToArray(); $pending.Remove($key)
  $t = [DateTimeOffset]::FromUnixTimeMilliseconds([long]([double]$f[0] * 1000)).LocalDateTime.ToString('HH:mm:ss.fff')
  # Payload layouts: GET cmd(2); SET cmd(2) dlen(2) data; reply/NOTIFY status(2) cmd(2) dlen(2) data.
  $cmd = ''; $data = @()
  if ($dir -eq 'H>D' -and $op -eq 2 -and $d.Length -ge 4) { $cmd = '{0:X2}{1:X2}' -f $d[1], $d[0]; $data = $d[4..($d.Length - 1)] }
  elseif ($dir -eq 'H>D' -and $d.Length -ge 2) { $cmd = '{0:X2}{1:X2}' -f $d[1], $d[0] }
  elseif ($d.Length -ge 6) { $cmd = '{0:X2}{1:X2}' -f $d[3], $d[2]; $data = $d[6..($d.Length - 1)] }
  elseif ($d.Length -ge 2) { $cmd = 'status={0:X2}{1:X2}' -f $d[1], $d[0] }
  $hexdata = -join ($data | ForEach-Object { '{0:x2}' -f $_ })
  $obj = [pscustomobject]@{ t = $t; dir = $dir; op = $ops[[int]$op]; cmd = $cmd; len = $data.Count; data = $hexdata }
  $out.Add($obj)
  '{0} {1} {2,-6} {3,-12} len={4,-4} {5}' -f $t, $dir, $obj.op, $cmd, $obj.len, $(if ($hexdata.Length -gt 160) { $hexdata.Substring(0, 160) + '...' } else { $hexdata })
}
if ($Json) { $out | ConvertTo-Json -Depth 3 | Out-File -Encoding utf8 $Json }

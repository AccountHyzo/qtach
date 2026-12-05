# Prints every control SETUP packet (and its OUT payload) from a USBPcap capture, decoded from the raw
# bytes, so class/vendor requests show up even where Wireshark has no dissector for them.
# Usage: .\tools\usbpcap-setup.ps1 -Pcap captures_switch\...\USBPcap3.pcap -From 24321 -To 24600
param([Parameter(Mandatory)][string]$Pcap, [int]$From = 1, [int]$To = [int]::MaxValue, [string]$Device = '')

$ts = 'C:\Program Files\Wireshark\tshark.exe'
# Host-to-device direction = IRP FDO -> PDO. (Windows PowerShell 5.1 strips the double quotes from native
# arguments, so string comparisons like usb.src == "host" can't be used here.)
$filter = "frame.number >= $From && frame.number <= $To && usb.transfer_type == 0x02 && usb.irp_info.direction == 0"
if ($Device) { $filter += " && usb.device_address == $Device" }

$req = @{ '00'='GET_STATUS'; '01'='CLEAR_FEATURE'; '03'='SET_FEATURE'; '05'='SET_ADDRESS'; '06'='GET_DESCRIPTOR';
          '08'='GET_CONFIGURATION'; '09'='SET_CONFIGURATION'; '0a'='GET_INTERFACE'; '0b'='SET_INTERFACE' }
$cls = @{ '01'='SET_CUR'; '81'='GET_CUR'; '82'='GET_MIN'; '83'='GET_MAX'; '84'='GET_RES';
          '20'='SET_LINE_CODING'; '21'='GET_LINE_CODING'; '22'='SET_CONTROL_LINE_STATE';
          'HID01'='GET_REPORT'; 'HID09'='SET_REPORT'; 'HID0a'='SET_IDLE'; 'HID0b'='SET_PROTOCOL' }

$frame = $null; $hex = New-Object System.Text.StringBuilder
function Write-Frame {
  if (-not $frame) { return }
  $b = ($hex.ToString() -split ' ') | Where-Object { $_ }
  if ($b.Count -lt 36) { return }
  $hdr = [Convert]::ToInt32($b[1] + $b[0], 16)
  $s = $b[$hdr..($hdr + 7)]
  $rt = $s[0]; $r = $s[1]
  $wV = $s[3] + $s[2]; $wI = $s[5] + $s[4]; $wL = [Convert]::ToInt32($s[7] + $s[6], 16)
  $type = ([Convert]::ToInt32($rt, 16) -shr 5) -band 3
  $name = switch ($type) {
    0 { $req[$r] }
    1 { if ($cls.ContainsKey($r)) { $cls[$r] } elseif ($cls.ContainsKey("HID$r")) { $cls["HID$r"] } }
    2 { 'VENDOR' }
  }
  if ($type -eq 1 -and @('01','09','0a','0b') -contains $r -and @('21','a1') -contains $rt) { $name = $cls["HID$r"] + '?/' + $name }
  $payload = ''
  if ($b.Count -gt $hdr + 8) { $payload = ($b[($hdr + 8)..($b.Count - 1)] -join '') -replace '(00)+$', '' }
  '{0,7} {1} {2,-6} rt={3} r={4} {5,-26} wV={6} wI={7} wL={8,-4} {9}' -f $frame.n, $frame.t, $frame.dst, $rt, $r, $name, $wV, $wI, $wL, $payload
}

# -P prints the summary line (No, epoch time, src, dst ...) before each hex dump.
& $ts -r $Pcap -Y $filter -P -x -t e 2>$null | ForEach-Object {
  # Check hex-dump lines first: "0010  00 03 ..." would also match the summary-line pattern.
  if ($_ -match '^[0-9a-f]{4}\s\s((?:[0-9a-f]{2} ){1,16})') {
    [void]$hex.Append($Matches[1])
  } elseif ($_ -match '^\s*(\d+)\s+(\d+\.\d+)\s+\S+\s+\S+\s+(\S+)\s') {
    Write-Frame
    $t = [DateTimeOffset]::FromUnixTimeMilliseconds([long]([double]$Matches[2] * 1000)).LocalDateTime.ToString('HH:mm:ss.fff')
    $frame = @{ n = $Matches[1]; t = $t; dst = $Matches[3] }; [void]$hex.Clear()
  }
}
Write-Frame

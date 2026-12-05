# Analyses EQ coefficient blocks (cmd 0E7F) against the EQ parameters (0E02) sent just before them,
# from the JSON written by tools/hid-messages.ps1. Hypothesis being tested (docs/PROTOCOL.md):
#   value = 24-bit signed Q1.23, bytes [mid, hi, 00, lo]; filter = b0, b1/2, b2, a1/2, a2 (RBJ peaking).
# Usage: .\tools\eq-coef.ps1 -Json eq_msgs.json [-Dump]
param([Parameter(Mandatory)][string]$Json, [switch]$Dump)

function ConvertFrom-Hex([string]$h) {
  $b = New-Object byte[] ($h.Length / 2)
  for ($i = 0; $i -lt $b.Length; $i++) { $b[$i] = [Convert]::ToByte($h.Substring($i * 2, 2), 16) }
  ,$b
}
function Get-Q23([byte[]]$b, [int]$o) {
  $v = ([int]$b[$o + 1] -shl 16) -bor ([int]$b[$o] -shl 8) -bor [int]$b[$o + 3]   # [int]: -shl on a byte stays a byte
  if ($v -ge 0x800000) { $v -= 0x1000000 }
  [int]$v
}
function Get-Peaking([double]$f, [double]$gainDb, [double]$q, [double]$fs) {
  # RBJ audio EQ cookbook peaking filter, normalised by a0; returns b0 b1 b2 a1 a2.
  $A = [Math]::Pow(10, $gainDb / 40); $w = 2 * [Math]::PI * $f / $fs
  $al = [Math]::Sin($w) / (2 * $q); $c = [Math]::Cos($w); $a0 = 1 + $al / $A
  # Each element parenthesised: in PowerShell the comma binds tighter than / and *.
  @(((1 + $al * $A) / $a0), ((-2 * $c) / $a0), ((1 - $al * $A) / $a0), ((-2 * $c) / $a0), ((1 - $al / $A) / $a0))
}

$msgs = @((Get-Content $Json -Raw | ConvertFrom-Json) | Where-Object { $_.dir -eq 'H>D' -and $_.cmd -in '0E02', '0E7F' })
$params = $null
foreach ($m in $msgs) {
  $b = ConvertFrom-Hex $m.data
  if ($m.cmd -eq '0E02') {
    $params = for ($i = 0; $i -lt $b[2]; $i++) {
      $o = 19 + 13 * $i
      [pscustomobject]@{ f = [BitConverter]::ToSingle($b, $o + 1); g = [BitConverter]::ToSingle($b, $o + 5); q = [BitConverter]::ToSingle($b, $o + 9) }
    }
    continue
  }
  $gains = ($params | ForEach-Object { '{0:+0;-0;0}' -f $_.g }) -join ' '
  "== {0}  gains [{1}]  header={2}  tail={3}" -f $m.t, $gains, (($m.data.Substring(0, 14))), $m.data.Substring($m.data.Length - 22)
  $nsec = $b[3]; $o = 7
  for ($s = 0; $s -lt $nsec; $s++) {
    $id = $b[$o]; $pre = -join ($b[($o + 1)..($o + 5)] | ForEach-Object { '{0:x2}' -f $_ }); $nf = $b[$o + 4]
    $vals = for ($k = 0; $k -lt 5 * $nf; $k++) { Get-Q23 $b ($o + 6 + 4 * $k) }
    $trail = Get-Q23 $b ($o + 6 + 20 * $nf)
    # Sample rate from filter 2 (a2 = (1-al)/(1+al), al = sin(w)/(2Q)), assuming the gain-0 relation.
    $a2 = $vals[9] / 8388608.0; $al = (1 - $a2) / (1 + $a2); $w = [Math]::Asin(2 * $al * $params[1].q)
    $fs = 2 * [Math]::PI * $params[1].f / $w
    # Compare every filter with RBJ at the nearest standard rate; filter 1 carries an extra pre-gain.
    # Section ids map to sample rates (verified on the flat curve, 2026-12-01).
    $rates = @{ 1 = 44100; 2 = 48000; 5 = 88200; 6 = 96000 }
    $std = if ($rates.ContainsKey([int]$id)) { $rates[[int]$id] } else { @(32000, 44100, 48000, 88200, 96000, 192000) | Sort-Object { [Math]::Abs($_ - $fs) } | Select-Object -First 1 }
    $maxErr = 0; $pregain = $vals[0] / 8388608.0 / (Get-Peaking $params[0].f $params[0].g $params[0].q $std)[0]
    for ($k = 0; $k -lt $nf; $k++) {
      $c = Get-Peaking $params[$k].f $params[$k].g $params[$k].q $std
      $exp = @($c[0], ($c[1] / 2), $c[2], ($c[3] / 2), $c[4])
      if ($k -eq 0) { for ($x = 0; $x -lt 3; $x++) { $exp[$x] *= $pregain } }
      for ($x = 0; $x -lt 5; $x++) {
        $e = [Math]::Min(8388607, [Math]::Round($exp[$x] * 8388608))
        $maxErr = [Math]::Max($maxErr, [Math]::Abs($e - $vals[5 * $k + $x]))
      }
    }
    '   sec id={0:x2} pre={1} fs~{2:0} -> {3}  pregain={4:0.######} ({5:+0.00;-0.00} dB)  trailer={6} ({7:0.######})  maxErr={8} LSB' -f `
      $id, $pre, $fs, $std, $pregain, (20 * [Math]::Log10($pregain)), $trail, ($trail / 8388608.0), $maxErr
    if ($Dump) { for ($k = 0; $k -lt $nf; $k++) { '      f{0,-2} {1}' -f ($k + 1), (($vals[(5 * $k)..(5 * $k + 4)] | ForEach-Object { '{0,9:0.000000}' -f ($_ / 8388608.0) }) -join ' ') } }
    $o += 6 + 20 * $nf + 4
  }
}

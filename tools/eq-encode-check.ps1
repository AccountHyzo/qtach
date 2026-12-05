# Reference encoder for the EQ coefficient block (cmd 0E7F), checked byte-for-byte against captures.
# Rebuilds every captured 0E7F from the 0E02 sent just before it (JSON from tools/hid-messages.ps1)
# and reports differing bytes. The Python implementation in src/qtach must match this.
# Usage: .\tools\eq-encode-check.ps1 -Json eq_msgs.json [-GridPerOctave 48]
param([Parameter(Mandatory)][string]$Json, [int]$GridPerOctave = 96)

# Section id -> sample rate, in block order. (Not an [ordered] dictionary: an int index on one is positional.)
$Rates = @(@(1, 44100), @(2, 48000), @(5, 88200), @(6, 96000))
$Headroom = 1 / 1.19                                                # b0 of the first filter (0x6b9022)

function ConvertFrom-Hex([string]$h) {
  $b = New-Object byte[] ($h.Length / 2)
  for ($i = 0; $i -lt $b.Length; $i++) { $b[$i] = [Convert]::ToByte($h.Substring($i * 2, 2), 16) }
  ,$b
}
function Add-Q([System.Collections.Generic.List[byte]]$out, [double]$x, [int]$frac) {
  # Signed 24-bit fixed point with $frac fraction bits, stored as [mid, hi, 00, lo].
  $v = [long][Math]::Round($x * [Math]::Pow(2, $frac))
  $v = [Math]::Max(-8388608, [Math]::Min(8388607, $v))
  if ($v -lt 0) { $v += 0x1000000 }
  $out.Add([byte](($v -shr 8) -band 0xff)); $out.Add([byte](($v -shr 16) -band 0xff)); $out.Add(0); $out.Add([byte]($v -band 0xff))
}
function Get-Peaking([double]$f, [double]$gainDb, [double]$q, [double]$fs) {
  $A = [Math]::Pow(10, $gainDb / 40); $w = 2 * [Math]::PI * $f / $fs
  $al = [Math]::Sin($w) / (2 * $q); $c = [Math]::Cos($w); $a0 = 1 + $al / $A
  @(((1 + $al * $A) / $a0), ((-2 * $c) / $a0), ((1 - $al * $A) / $a0), ((-2 * $c) / $a0), ((1 - $al / $A) / $a0))
}
function Get-PeakDb($bands, [double]$fs) {
  # Peak of the cascade's magnitude response on a log grid from 20 Hz to 20 kHz.
  $peak = -1e9
  for ($x = [Math]::Log(20, 2); $x -le [Math]::Log(20000, 2); $x += 1.0 / $GridPerOctave) {
    $w = 2 * [Math]::PI * [Math]::Pow(2, $x) / $fs; $db = 0
    foreach ($bd in $bands) {
      $c = Get-Peaking $bd.f $bd.g $bd.q $fs
      $cr = [Math]::Cos($w); $ci = -[Math]::Sin($w); $c2r = [Math]::Cos(2 * $w); $c2i = -[Math]::Sin(2 * $w)
      $nr = $c[0] + $c[1] * $cr + $c[2] * $c2r; $ni = $c[1] * $ci + $c[2] * $c2i
      $dr = 1 + $c[3] * $cr + $c[4] * $c2r; $di = $c[3] * $ci + $c[4] * $c2i
      $db += 10 * [Math]::Log10(($nr * $nr + $ni * $ni) / ($dr * $dr + $di * $di))
    }
    $peak = [Math]::Max($peak, $db)
  }
  $peak
}
function New-CoefBlock($bands) {
  $out = New-Object System.Collections.Generic.List[byte]
  foreach ($x in 0x00, 0x4c, 0x03, 0x04, 0x00, 0x00, 0x00) { $out.Add([byte]$x) }
  # Filter order: stable sort by gain, highest first (boosts, then flat, then cuts; band order on ties).
  # Every capture so far also fits "boost group, flat group, cut group, each in band order"; a curve
  # like 31 Hz +2 / 1 kHz +6 would tell the two apart.
  $i = 0
  $order = @($bands | ForEach-Object { [pscustomobject]@{ bd = $_; i = $i++ } } |
    Sort-Object @{ Expression = { $_.bd.g }; Descending = $true }, @{ Expression = { $_.i } } | ForEach-Object { $_.bd })
  foreach ($r in $Rates) {
    $id = $r[0]; $fs = $r[1]
    foreach ($x in $id, 0x00, 0x67, 0x00, $order.Count, 0x00) { $out.Add([byte]$x) }
    $make = 1 / $Headroom; $first = $true
    foreach ($bd in $order) {
      $c = Get-Peaking $bd.f $bd.g $bd.q $fs
      $make *= $c[0]
      $s = if ($first) { $Headroom / $c[0] } else { 1 / $c[0] }; $first = $false
      Add-Q $out ($c[0] * $s) 23; Add-Q $out ($c[1] * $s / 2) 23; Add-Q $out ($c[2] * $s) 23
      Add-Q $out ($c[3] / 2) 23; Add-Q $out $c[4] 23
    }
    Add-Q $out $make 18
  }
  $peak = [Math]::Max(0, [int][Math]::Round((Get-PeakDb $bands 48000) * 100))
  foreach ($x in 0x03, 0x08, 0x00) { $out.Add([byte]$x) }
  foreach ($k in 1..2) { $out.AddRange([BitConverter]::GetBytes([uint32]$peak)) }
  ,$out.ToArray()
}

$msgs = @((Get-Content $Json -Raw | ConvertFrom-Json) | Where-Object { $_.dir -eq 'H>D' -and $_.cmd -in '0E02', '0E7F' })
$bands = $null
foreach ($m in $msgs) {
  $b = ConvertFrom-Hex $m.data
  if ($m.cmd -eq '0E02') {
    $bands = for ($i = 0; $i -lt $b[2]; $i++) {
      $o = 19 + 13 * $i
      [pscustomobject]@{ f = [BitConverter]::ToSingle($b, $o + 1); g = [BitConverter]::ToSingle($b, $o + 5); q = [BitConverter]::ToSingle($b, $o + 9) }
    }
    continue
  }
  $mine = New-CoefBlock $bands
  $diff = @(for ($i = 0; $i -lt [Math]::Max($b.Length, $mine.Length); $i++) { if ($i -ge $b.Length -or $i -ge $mine.Length -or $b[$i] -ne $mine[$i]) { $i } })
  $body = @($diff | Where-Object { $_ -lt $b.Length - 8 })
  $capPeak = [BitConverter]::ToUInt32($b, $b.Length - 4); $myPeak = [BitConverter]::ToUInt32($mine, $mine.Length - 4)
  '{0}  gains [{1}]  len {2}/{3}  body diffs: {4}  peak captured {5} / mine {6}' -f $m.t, (($bands | ForEach-Object { '{0:+0;-0;0}' -f $_.g }) -join ' '), $b.Length, $mine.Length, $(if ($body.Count) { "$($body.Count) bytes at " + (($body | Select-Object -First 8) -join ',') } else { 'none' }), $capPeak, $myPeak
}

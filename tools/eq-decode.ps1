# Decodes EQ parameter messages (cmd 0E02, SET from host or NOTIFY from headset) from the JSON written
# by tools/hid-messages.ps1. Layout (docs/PROTOCOL.md):
#   preset(1) 01 nbands(1) u32 0 u32 samplerate 8x00 | nbands x [type(1) freq f32 gain f32 q f32] | name ASCII
# Usage: .\tools\eq-decode.ps1 -Json eq_msgs.json
param([Parameter(Mandatory)][string]$Json)

function ConvertFrom-Hex([string]$h) {
  $b = New-Object byte[] ($h.Length / 2)
  for ($i = 0; $i -lt $b.Length; $i++) { $b[$i] = [Convert]::ToByte($h.Substring($i * 2, 2), 16) }
  ,$b
}

# Parenthesised: Windows PowerShell 5.1's ConvertFrom-Json emits the whole array as ONE pipeline object.
(Get-Content $Json -Raw | ConvertFrom-Json) | Where-Object { $_.cmd -eq '0E02' } | ForEach-Object {
  $b = ConvertFrom-Hex $_.data
  $n = $b[2]
  $rate = [BitConverter]::ToUInt32($b, 7)
  $bands = for ($i = 0; $i -lt $n; $i++) {
    $o = 19 + 13 * $i
    $f = [BitConverter]::ToSingle($b, $o + 1); $g = [BitConverter]::ToSingle($b, $o + 5); $q = [BitConverter]::ToSingle($b, $o + 9)
    $s = '{0}:{1:+0.#;-0.#;0}' -f $(if ($f -ge 1000) { '{0}k' -f ($f / 1000) } else { $f }), $g
    if ($b[$o] -ne 1) { $s += "/t$($b[$o])" }
    if ($q -ne 1) { $s += "/q$q" }
    $s
  }
  $nameStart = 19 + 13 * $n
  $name = if ($b.Length -gt $nameStart) { [Text.Encoding]::ASCII.GetString($b, $nameStart, $b.Length - $nameStart) } else { '' }
  '{0} {1} {2,-6} preset=0x{3:x2} b1={4:x2} rate={5} name="{6}"  {7}' -f $_.t, $_.dir, $_.op, $b[0], $b[1], $rate, $name, ($bands -join ' ')
}

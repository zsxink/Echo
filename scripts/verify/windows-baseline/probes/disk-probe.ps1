[Console]::OutputEncoding=[Text.Encoding]::UTF8
$p = Join-Path $env:TEMP 'echo-disk-probe.bin'
$size = 4 * 1MB
$buf = New-Object byte[] $size
$sw = [Diagnostics.Stopwatch]::StartNew()
$fs = [IO.File]::Open($p, 'Create', 'Write', 'None')
for ($i = 0; $i -lt 128; $i++) { $fs.Write($buf, 0, $size) }
$fs.Flush($true)
$fs.Close()
$sw.Stop()
$writeMs = $sw.ElapsedMilliseconds
"write_512MB_ms={0} MBps={1:N1}" -f $writeMs, (512 / ($writeMs / 1000.0))

$sw.Restart()
$fs = [IO.File]::Open($p, 'Open', 'Read', 'None')
$total = 0
while (($n = $fs.Read($buf, 0, $size)) -gt 0) { $total += $n }
$fs.Close()
$sw.Stop()
$readMs = $sw.ElapsedMilliseconds
"read_512MB_ms={0} MBps={1:N1}" -f $readMs, (512 / ($readMs / 1000.0))
Remove-Item $p -Force

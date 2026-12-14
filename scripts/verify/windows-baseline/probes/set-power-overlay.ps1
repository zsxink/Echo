[Console]::OutputEncoding=[Text.Encoding]::UTF8
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class PwrOverlay {
    [DllImport("powrprof.dll")]
    public static extern uint PowerSetActiveOverlayScheme(Guid overlay);
    [DllImport("powrprof.dll")]
    public static extern uint PowerGetActiveOverlayScheme(out Guid overlay);
}
"@

$before = [Guid]::Empty
$r0 = [PwrOverlay]::PowerGetActiveOverlayScheme([ref]$before)
Write-Output ("before_rc=" + $r0 + " before=" + $before)

$best = [Guid]::Parse("ded574b5-45a0-4f42-8737-46345c09c238")
$r1 = [PwrOverlay]::PowerSetActiveOverlayScheme($best)
Write-Output ("set_rc=" + $r1)

$after = [Guid]::Empty
$r2 = [PwrOverlay]::PowerGetActiveOverlayScheme([ref]$after)
Write-Output ("after_rc=" + $r2 + " after=" + $after)

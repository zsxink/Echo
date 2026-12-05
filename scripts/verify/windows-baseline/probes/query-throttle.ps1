[Console]::OutputEncoding=[Text.Encoding]::UTF8
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class Throttle {
    [StructLayout(LayoutKind.Sequential)]
    public struct State { public uint Version; public uint ControlMask; public uint StateMask; }
    [DllImport("kernel32.dll", SetLastError=true)]
    public static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
    [DllImport("kernel32.dll", SetLastError=true)]
    public static extern bool GetProcessInformation(IntPtr h, int cls, ref State info, int size);
    [DllImport("kernel32.dll", SetLastError=true)]
    public static extern bool CloseHandle(IntPtr h);
    public static string Query(uint pid) {
        IntPtr h = OpenProcess(0x1000, false, pid);
        if (h == IntPtr.Zero) return "open_failed=" + Marshal.GetLastWin32Error();
        try {
            State s = new State();
            s.Version = 1;
            bool ok = GetProcessInformation(h, 4, ref s, Marshal.SizeOf(typeof(State)));
            if (!ok) return "get_failed=" + Marshal.GetLastWin32Error();
            return string.Format("control=0x{0:X} state=0x{1:X} exec_throttled={2}", s.ControlMask, s.StateMask, ((s.ControlMask & 1) != 0 && (s.StateMask & 1) != 0));
        } finally { CloseHandle(h); }
    }
}
"@
$names = 'claude','node','WindowsTerminal','powershell'
foreach ($name in $names) {
    Get-Process $name -ErrorAction SilentlyContinue | ForEach-Object {
        "{0} pid={1} prio={2} throttle={3}" -f $_.ProcessName, $_.Id, $_.PriorityClass, ([Throttle]::Query([uint32]$_.Id))
    }
}

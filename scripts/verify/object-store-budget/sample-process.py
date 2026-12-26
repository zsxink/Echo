"""Take same-host process samples. No environment values or paths are logged."""
import ctypes
import json
import os
import sys


def darwin(pid):
    # sys/resource.h, rusage_info_v2. CPU counters are in Mach time units.
    lib = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)
    info = (ctypes.c_uint64 * 20)()
    ratio = (ctypes.c_uint32 * 2)()
    if lib.proc_pid_rusage(pid, 2, ctypes.byref(info)) or lib.mach_timebase_info(ctypes.byref(ratio)):
        raise OSError(ctypes.get_errno(), "cannot read process counters")
    return dict(cpu_ns=(info[2] + info[3]) * ratio[0] // ratio[1], rss=info[8],
                read_bytes=info[18], write_bytes=info[19])


def linux(pid):
    with open(f"/proc/{pid}/stat", encoding="ascii") as source:
        stat = source.read().rsplit(")", 1)[1].split()
    with open(f"/proc/{pid}/io", encoding="ascii") as source:
        io = dict(line.split(": ") for line in source)
    return dict(cpu_ns=(int(stat[11]) + int(stat[12])) * 10**9 // os.sysconf("SC_CLK_TCK"),
                rss=int(stat[21]) * os.sysconf("SC_PAGE_SIZE"),
                read_bytes=int(io["read_bytes"]), write_bytes=int(io["write_bytes"]))


sample = {"darwin": darwin, "linux": linux}[sys.platform]
print(json.dumps(dict(client=sample(os.getppid()), server=sample(int(os.environ["ECHO_T20_PID"])),
                      access_offset=os.stat(os.environ["ECHO_T20_ACCESS_LOG"]).st_size)))

"""Measure a single build and its workers. No sampler belongs to the measured group."""

import json
import os
import subprocess
import sys
import time

INTERVAL = 0.020
TIMEOUT = 1790  # Leave time to clean up before the runner's 1800 s timeout.


def observe(read_group, started):
    peak = observations = processes = 0
    while True:
        tick = time.monotonic()
        if tick - started > TIMEOUT:
            raise TimeoutError("build resource pass timed out")
        sample = read_group()
        if sample is None:
            break
        rss, count = sample
        peak = max(peak, rss)
        processes = max(processes, count)
        observations += 1
        time.sleep(max(0, INTERVAL - (time.monotonic() - tick)))
    return dict(elapsedMs=(time.monotonic() - started) * 1000, peakRssBytes=peak,
                peakProcesses=processes, observations=observations)


def posix_build(command):
    import signal

    started = time.monotonic()
    pid = os.posix_spawn(command[0], command, os.environ, setpgroup=0)
    outcome = None

    def read_group():
        nonlocal outcome
        waited = os.wait4(pid, os.WNOHANG)
        if waited[0]:
            outcome = waited
            return None
        rows = subprocess.check_output(["ps", "-A", "-o", "pgid=,rss="], text=True)
        sizes = [int(rss) for group, rss in (line.split() for line in rows.splitlines())
                 if int(group) == pid]
        return sum(sizes) * 1024, len(sizes)

    try:
        result = observe(read_group, started)
        _, status, usage = outcome
        code = os.waitstatus_to_exitcode(status)
        if code:
            raise SystemExit(code if code > 0 else 128 - code)
        return dict(result, userMs=usage.ru_utime * 1000, systemMs=usage.ru_stime * 1000)
    finally:
        if outcome is None:
            try:
                os.killpg(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)


def windows_build(command):
    import _winapi
    import ctypes as c
    from ctypes.wintypes import DWORD, HANDLE

    kernel = c.WinDLL("kernel32", use_last_error=True)
    kernel.CreateJobObjectW.restype = kernel.OpenProcess.restype = HANDLE
    kernel.ResumeThread.restype = DWORD

    class Accounting(c.Structure):  # JOBOBJECT_BASIC_ACCOUNTING_INFORMATION
        _fields_ = [("user", c.c_int64), ("kernel", c.c_int64),
                    ("period", c.c_int64 * 2), ("counts", DWORD * 4)]

    class Memory(c.Structure):  # PROCESS_MEMORY_COUNTERS
        _fields_ = [("size", DWORD), ("faults", DWORD), ("peak", c.c_size_t),
                    ("working_set", c.c_size_t), ("other", c.c_size_t * 6)]

    def check(ok):
        if not ok:
            raise c.WinError(c.get_last_error())

    job = kernel.CreateJobObjectW(None, None)
    check(job)

    def query(kind, info):
        check(kernel.QueryInformationJobObject(HANDLE(job), kind, c.byref(info), c.sizeof(info), None))

    # Start suspended so even the first worker inherits membership in this job.
    process = thread = None
    try:
        startup = subprocess.STARTUPINFO()
        startup.dwFlags = subprocess.STARTF_USESTDHANDLES
        startup.hStdInput = _winapi.GetStdHandle(-10)
        startup.hStdOutput = _winapi.GetStdHandle(-11)
        startup.hStdError = _winapi.GetStdHandle(-12)
        started = time.monotonic()
        process, thread, _, _ = _winapi.CreateProcess(
            command[0], subprocess.list2cmdline(command), None, None, True,
            0x4, None, None, startup)  # CREATE_SUSPENDED
        check(kernel.AssignProcessToJobObject(HANDLE(job), HANDLE(process)))
        check(kernel.ResumeThread(HANDLE(thread)) != 0xFFFFFFFF)

        class Members(c.Structure):  # JOBOBJECT_BASIC_PROCESS_ID_LIST
            _fields_ = [("assigned", DWORD), ("count", DWORD), ("ids", c.c_size_t * 1024)]

        members = Members()
        memory = Memory()

        def read_group():
            query(3, members)  # JobObjectBasicProcessIdList
            if not members.count:
                return None
            total = 0
            for pid in members.ids[:members.count]:
                handle = kernel.OpenProcess(0x1000, False, DWORD(pid))  # QUERY_LIMITED_INFORMATION
                if not handle:
                    if c.get_last_error() == 87:  # PID exited since enumeration
                        continue
                    check(False)
                try:
                    if kernel.K32GetProcessMemoryInfo(HANDLE(handle), c.byref(memory), c.sizeof(memory)):
                        total += memory.working_set
                    elif _winapi.GetExitCodeProcess(handle) == 259:  # STILL_ACTIVE
                        check(False)
                finally:
                    _winapi.CloseHandle(handle)
            return total, members.count

        result = observe(read_group, started)
        _winapi.WaitForSingleObject(process, 1000)
        code = _winapi.GetExitCodeProcess(process)
        if code:
            raise SystemExit(code)
        usage = Accounting()
        query(1, usage)  # Includes CPU consumed by workers that have already exited.
        return dict(result, userMs=usage.user / 10000, systemMs=usage.kernel / 10000)
    finally:
        if process:
            if _winapi.GetExitCodeProcess(process) == 259:
                _winapi.TerminateProcess(process, 1)
            _winapi.CloseHandle(thread)
            _winapi.CloseHandle(process)
        kernel.TerminateJobObject(HANDLE(job), 1)
        _winapi.CloseHandle(job)


if __name__ == "__main__":
    measure = windows_build if os.name == "nt" else posix_build
    print("\n__WAKE_RESOURCES__" + json.dumps(measure(sys.argv[1:])))

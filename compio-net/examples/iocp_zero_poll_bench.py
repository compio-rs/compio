"""Compare two builds of iocp_zero_poll_bench. See iocp_zero_poll_bench.md.

Usage: python iocp_zero_poll_bench.py BASE_EXE NEW_EXE [DEPTH BURSTS PAIRS]
"""
import csv
import ctypes
import ctypes.wintypes as win
import json
import random
import statistics
import subprocess
import sys

WARMUP = 96
SEED = 1901153
CPU = 2
METRICS = ("runnable_p99_ns", "runnable_p95_ns", "recv_p99_ns", "recv_p95_ns", "throughput", "polls")

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
kernel.OpenProcess.argtypes = (win.DWORD, win.BOOL, win.DWORD)
kernel.OpenProcess.restype = win.HANDLE
kernel.SetProcessAffinityMask.argtypes = (win.HANDLE, ctypes.c_size_t)
kernel.CloseHandle.argtypes = (win.HANDLE,)


def trial(exe, depth, bursts):
    """Run one fresh process pinned to one logical CPU and return its row."""
    command = [exe, str(depth), str(bursts), str(WARMUP)]
    with subprocess.Popen(command, stdout=subprocess.PIPE, text=True) as process:
        # PROCESS_SET_INFORMATION
        handle = kernel.OpenProcess(0x0200, False, process.pid)
        if not handle or not kernel.SetProcessAffinityMask(handle, 1 << CPU):
            raise ctypes.WinError(ctypes.get_last_error())
        kernel.CloseHandle(handle)
        stdout, _ = process.communicate(timeout=60)
        if process.returncode:
            raise RuntimeError(f"{exe} failed with exit code {process.returncode}")
    (row,) = csv.DictReader(stdout.splitlines())
    row = {key: int(value) for key, value in row.items()}
    row["throughput"] = row["received"] / (row["elapsed_ns"] / 1e9)
    return row


def summary(pairs, metric):
    base = [pair[0][metric] for pair in pairs]
    new = [pair[1][metric] for pair in pairs]
    changes = [(b / a - 1) * 100 for a, b in zip(base, new)]
    randomizer = random.Random(SEED)
    medians = sorted(statistics.median(randomizer.choices(changes, k=len(changes))) for _ in range(10000))
    return {
        "base_median": statistics.median(base),
        "new_median": statistics.median(new),
        "median_paired_change_pct": round(statistics.median(changes), 1),
        "interval_95_pct": [round(medians[250], 1), round(medians[9749], 1)],
        "pairs_lower": sum(change < 0 for change in changes),
    }


def main():
    exes = sys.argv[1:3]
    depth, bursts, count = (int(arg) for arg in sys.argv[3:6] or (256, 600, 10))
    # Half of the pairs run the base build first.
    firsts = [0, 1] * (count // 2)
    random.Random(SEED).shuffle(firsts)
    pairs = []
    for first in firsts:
        rows = {arm: trial(exes[arm], depth, bursts) for arm in (first, 1 - first)}
        pairs.append((rows[0], rows[1]))
    print(json.dumps({metric: summary(pairs, metric) for metric in METRICS}, indent=1))


if __name__ == "__main__":
    main()

# Immediate IOCP poll benchmark

This benchmark compares two batch sizes for the immediate IOCP poll. It runs on
Windows only and needs Python 3.

## What it measures

Each burst does these steps:

1. It starts `DEPTH` overlapped UDP receives on a loopback socket.
2. It sends one datagram for each receive.
3. It queues 8 short tasks that are ready to run.
4. It repeats an immediate poll and a run of the executor until all are done.

The program reports the wait of the 8 ready tasks, the latency of the receives,
and the number of polls.

## Build the two executables

Build the batch of 16, which is the default:

```powershell
cargo build --release -p compio-net --example iocp_zero_poll_bench
copy target\release\examples\iocp_zero_poll_bench.exe batch-16.exe
```

Build the batch of 1024. In `compio-driver/src/sys/driver/iocp/cp/mod.rs`, set
`IMMEDIATE_CAPACITY` to `1024`. Then build again:

```powershell
cargo build --release -p compio-net --example iocp_zero_poll_bench
copy target\release\examples\iocp_zero_poll_bench.exe batch-1024.exe
```

Set `IMMEDIATE_CAPACITY` back to `16`.

## Run

Close other programs first. Each command runs pairs of fresh processes on
logical CPU 2 and prints the median of each metric and the paired change.

A burst of 256 receives. The batch of 1024 takes them in few polls, so the
ready tasks wait behind them:

```powershell
python compio-net\examples\iocp_zero_poll_bench.py batch-1024.exe batch-16.exe 256 600 10
```

A burst of 8 receives. Both batches take them in one poll, so the difference is
the cost of the larger request:

```powershell
python compio-net\examples\iocp_zero_poll_bench.py batch-1024.exe batch-16.exe 8 6500 20
```

The arguments after the executables are `DEPTH`, the number of bursts for each
process, and the number of pairs.

## Read the output

`runnable_p99_ns` is the wait of the ready tasks. `recv_p99_ns` is the receive
latency. `polls` is the number of immediate polls. `pairs_lower` is the number
of pairs where the batch of 16 gave the lower value.

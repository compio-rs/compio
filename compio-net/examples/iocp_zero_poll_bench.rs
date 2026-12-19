//! Burst benchmark for the immediate IOCP poll. See `iocp_zero_poll_bench.md`
//! for how to run it.

use std::{
    cell::{Cell, RefCell},
    hint::black_box,
    io,
    net::{Ipv4Addr, UdpSocket as StdUdpSocket},
    rc::Rc,
    time::{Duration, Instant},
};

use compio_net::UdpSocket;
use compio_runtime::Runtime;

const RUNNABLE_TASKS: usize = 8;

struct Burst {
    submitted: Cell<usize>,
    finished: Cell<usize>,
    sent: RefCell<Vec<Instant>>,
    receive_ns: RefCell<Vec<u64>>,
    runnable_ns: RefCell<Vec<u64>>,
}

fn ns(duration: Duration) -> u64 {
    duration.as_nanos() as u64
}

fn burst(
    runtime: &Runtime,
    receiver: &UdpSocket,
    sender: &StdUdpSocket,
    depth: usize,
) -> io::Result<(Rc<Burst>, usize)> {
    let burst = Rc::new(Burst {
        submitted: Cell::new(0),
        finished: Cell::new(0),
        sent: RefCell::new(Vec::with_capacity(depth)),
        receive_ns: RefCell::new(vec![0; depth]),
        runnable_ns: RefCell::new(Vec::with_capacity(RUNNABLE_TASKS)),
    });
    for _ in 0..depth {
        let receiver = receiver.clone();
        let state = burst.clone();
        runtime
            .spawn(async move {
                state.submitted.set(state.submitted.get() + 1);
                let (count, payload) = receiver.recv(Vec::with_capacity(8)).await.unwrap();
                assert_eq!(count, 8);
                let seq = u64::from_le_bytes(payload.try_into().unwrap()) as usize;
                let elapsed = ns(state.sent.borrow()[seq].elapsed()).max(1);
                let mut observations = state.receive_ns.borrow_mut();
                assert_eq!(observations[seq], 0, "duplicate datagram {seq}");
                observations[seq] = elapsed;
                state.finished.set(state.finished.get() + 1);
            })
            .detach();
    }

    while burst.submitted.get() < depth {
        assert!(
            runtime.run() || burst.submitted.get() == depth,
            "receive tasks stopped making progress"
        );
    }
    assert_eq!(burst.finished.get(), 0, "receive completed before send");
    for seq in 0..depth {
        burst.sent.borrow_mut().push(Instant::now());
        assert_eq!(sender.send(&(seq as u64).to_le_bytes())?, 8);
    }

    let runnable_at = Instant::now();
    for task in 0..RUNNABLE_TASKS {
        let state = burst.clone();
        runtime
            .spawn(async move {
                state
                    .runnable_ns
                    .borrow_mut()
                    .push(ns(runnable_at.elapsed()));
                let mut work = black_box(task);
                for _ in 0..128 {
                    work = black_box(work.wrapping_mul(17).wrapping_add(5));
                }
                black_box(work);
            })
            .detach();
    }

    let deadline = runnable_at + Duration::from_secs(3);
    let mut turns = 0;
    while burst.finished.get() < depth || burst.runnable_ns.borrow().len() < RUNNABLE_TASKS {
        assert!(
            Instant::now() < deadline,
            "burst timed out at {}/{} receives",
            burst.finished.get(),
            depth
        );
        runtime.poll_with(Some(Duration::ZERO));
        runtime.run();
        turns += 1;
    }
    assert!(burst.receive_ns.borrow().iter().all(|sample| *sample != 0));
    Ok((burst, turns))
}

fn percentile(sorted: &[u64], percentile: usize) -> u64 {
    sorted[(sorted.len() * percentile).div_ceil(100) - 1]
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let depth: usize = args
        .next()
        .expect("supply burst depth")
        .parse()
        .expect("invalid depth");
    let waves: usize = args
        .next()
        .expect("supply number of measured bursts")
        .parse()
        .expect("invalid burst count");
    let warmup: usize = args
        .next()
        .expect("supply warm-up count")
        .parse()
        .expect("invalid warm-up count");
    assert!(depth > 0 && waves > 0 && args.next().is_none());
    let runtime = Runtime::new()?;
    let receiver =
        runtime.enter(|| UdpSocket::from_std(StdUdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?))?;
    let sender = StdUdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    sender.connect(receiver.local_addr()?)?;
    runtime.enter(|| {
        for _ in 0..warmup {
            burst(&runtime, &receiver, &sender, depth)?;
        }
        let mut receive_ns = Vec::with_capacity(waves * depth);
        let mut runnable_ns = Vec::with_capacity(waves * RUNNABLE_TASKS);
        let mut polls = 0;
        let started = Instant::now();
        for _ in 0..waves {
            let (burst, turns) = burst(&runtime, &receiver, &sender, depth)?;
            polls += turns;
            receive_ns.extend_from_slice(&burst.receive_ns.borrow());
            runnable_ns.extend_from_slice(&burst.runnable_ns.borrow());
        }
        let elapsed = started.elapsed();
        assert_eq!(runtime.num_alive_tasks(), 0);
        assert_eq!(receive_ns.len(), waves * depth);
        assert_eq!(runnable_ns.len(), waves * RUNNABLE_TASKS);
        receive_ns.sort_unstable();
        runnable_ns.sort_unstable();
        println!(
            "depth,waves,runnable_tasks,received,polls,elapsed_ns,recv_p50_ns,recv_p95_ns,\
             recv_p99_ns,runnable_p50_ns,runnable_p95_ns,runnable_p99_ns"
        );
        println!(
            "{depth},{waves},{},{},{polls},{},{},{},{},{},{},{}",
            runnable_ns.len(),
            receive_ns.len(),
            ns(elapsed),
            percentile(&receive_ns, 50),
            percentile(&receive_ns, 95),
            percentile(&receive_ns, 99),
            percentile(&runnable_ns, 50),
            percentile(&runnable_ns, 95),
            percentile(&runnable_ns, 99)
        );
        Ok(())
    })
}

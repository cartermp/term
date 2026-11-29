# Resize benchmark evidence

Linux cloud machine, Rust 1.100.1, release profile; measurements from the
same `terminal-bench` workload during this stack. These are CPU timings,
not macOS input-to-paint measurements.

| Workload | Before compact row transfer | After |
|---|---:|---:|
| Two full-history reflows, 120→80→160 columns, 10,000 retained rows | 91.59 ms | 7.86 ms |

Reflow previously padded every history row to the new width, cloned that
row, and copied its trimmed contents again. It now keeps off-screen rows
compact, moves their allocations into history, and pads only the live grid.
This also avoids retaining a wide allocation behind a short history line.

The after run parsed 14,848,000 bytes in 514 ms, with 256-line chunk p95
1.43 ms. History search took 1.96 ms. Parsing timings vary with shared-host
load; this change targets resize allocation/copy costs specifically.

The PTY integration test separately enqueued 1 MiB in about 0.43 ms and
verified byte-for-byte delivery through a real PTY. That does not measure
native input-to-paint latency. Reproduce with:

```sh
cargo run --locked --release --example terminal-bench
cargo test --locked --test pty_roundtrip -- --nocapture
```

Native frame/idle CPU/memory targets and real CLI smoke checks remain in
[development validation](development-validation.md).

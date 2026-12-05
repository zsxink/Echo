//! LAN sync end-to-end performance baseline: idle watch, caught-up cycles,
//! remote-apply batches, snapshot pagination and resource transfer.
//!
//! Every test in this module is `#[ignore]`d manual measurement code. It builds
//! two private synthetic libraries through `LanMergeFixture` and talks to a
//! loopback TLS host; it never opens a real user library. Tests print one
//! `ECHO_SYNC_PERF {json}` line per scenario for the runner to collect.
//!
//! Suggested invocation:
//!
//! ```text
//! cargo test -p echo-app --bin Echo --release -- --ignored --nocapture \
//!   --test-threads=1 performance::
//! ```

#![allow(clippy::wildcard_imports)]
// The baseline reports human-readable percentages and rates from integer
// counters; f64 has ample range for these measurement magnitudes.
#![allow(clippy::cast_precision_loss)]

use super::tests::*;
use std::time::{Duration, Instant};

const MARKER: &str = "ECHO_SYNC_PERF ";

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name).map_or(default, |value| {
        value.parse().unwrap_or_else(|_| panic!("invalid {name}"))
    })
}

fn distribution_ms(samples: &[Duration]) -> serde_json::Value {
    let mut values: Vec<f64> = samples
        .iter()
        .map(|sample| sample.as_secs_f64() * 1_000.0)
        .collect();
    values.sort_by(f64::total_cmp);
    let percentile = |percentage: usize| {
        let index = (values.len() * percentage).div_ceil(100) - 1;
        values[index]
    };
    serde_json::json!({
        "samples": values.len(),
        "min_ms": values[0],
        "p50_ms": percentile(50),
        "p95_ms": percentile(95),
        "max_ms": values[values.len() - 1],
        "mean_ms": values.iter().sum::<f64>() / values.len() as f64,
    })
}

/// This process's cumulative user+system CPU time. `None` where the platform
/// has no cheap probe; the marker then omits the CPU figure instead of
/// failing the whole scenario.
fn process_cpu_time() -> Option<Duration> {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("ps")
            .args(["-o", "time=", "-p", &std::process::id().to_string()])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let text = text.trim();
        let mut parts = text.split(':').collect::<Vec<_>>();
        let seconds = if parts.len() == 3 {
            let hours: f64 = parts.remove(0).parse().ok()?;
            let minutes: f64 = parts.remove(0).parse().ok()?;
            let seconds: f64 = parts.remove(0).parse().ok()?;
            hours.mul_add(3600.0, minutes.mul_add(60.0, seconds))
        } else {
            let minutes: f64 = parts.first()?.parse().ok()?;
            let seconds: f64 = parts.get(1)?.parse().ok()?;
            minutes.mul_add(60.0, seconds)
        };
        Some(Duration::from_secs_f64(seconds))
    }
    #[cfg(target_os = "linux")]
    {
        // /proc/self/stat fields 14/15 are utime/stime in USER_HZ (100 on all
        // mainstream configurations).
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        let fields = stat[stat.rfind(')')? + 2..]
            .split_whitespace()
            .collect::<Vec<_>>();
        let ticks = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
        Some(Duration::from_secs_f64(ticks as f64 / 100.0))
    }
    #[cfg(windows)]
    {
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {}).CPU", std::process::id()),
            ])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let seconds = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<f64>()
            .ok()?;
        Some(Duration::from_secs_f64(seconds))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        None
    }
}

fn process_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Some(
            String::from_utf8_lossy(&output.stdout)
                .trim()
                .parse::<u64>()
                .ok()?
                * 1024,
        )
    }
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let kilobytes = status
            .lines()
            .find(|line| line.starts_with("VmRSS:"))?
            .split_whitespace()
            .nth(1)?
            .parse::<u64>()
            .ok()?;
        Some(kilobytes * 1024)
    }
    #[cfg(windows)]
    {
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {}).WorkingSet64", std::process::id()),
            ])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<u64>()
            .ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        None
    }
}

/// Loopback byte counters. Other processes can also use loopback, so the S1
/// marker treats this as an upper bound. Windows has no per-interface
/// loopback counter exposed without extra tooling and returns `None`.
fn loopback_bytes() -> Option<(u64, u64)> {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("netstat")
            .args(["-ibn"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        let line = text
            .lines()
            .find(|line| line.starts_with("lo0 ") && line.contains("<Link#"))?;
        let numbers: Vec<u64> = line
            .split_whitespace()
            .filter_map(|field| field.parse::<u64>().ok())
            .collect();
        // Name Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll
        // `<Link#1>` and the empty address column are non-numeric, so the
        // numeric fields are [Mtu, Ipkts, Ierrs, Ibytes, Opkts, Oerrs, Obytes,
        // Coll].
        Some((*numbers.get(3)?, *numbers.get(6)?))
    }
    #[cfg(target_os = "linux")]
    {
        // /proc/net/dev: iface: rx_bytes packets errs drop fifo frame
        // compressed multicast tx_bytes ...
        let text = std::fs::read_to_string("/proc/net/dev").ok()?;
        let line = text
            .lines()
            .find(|line| line.trim_start().starts_with("lo:"))?;
        let fields = line
            .split_once(':')?
            .1
            .split_whitespace()
            .collect::<Vec<_>>();
        Some((fields.first()?.parse().ok()?, fields.get(8)?.parse().ok()?))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

#[allow(clippy::needless_pass_by_value)]
fn marker(value: serde_json::Value) {
    println!("{MARKER}{value}");
}

fn replica_head(fixture: &LanMergeFixture) -> Option<u64> {
    fixture
        .provisioner
        .scan_deps
        .control
        .durability()
        .expect("replica durability")
        .persisted_head_sequence(fixture.root)
        .expect("replica persisted head")
}

/// Files and bytes under a library's `echo/` journal. A caught-up cycle must
/// not add any; an applying cycle's delta is the durable write amplification.
fn journal_stats(library: &std::path::Path) -> (usize, u64) {
    fn walk(path: &std::path::Path, files: &mut usize, bytes: &mut u64) {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                walk(&entry.path(), files, bytes);
            } else if metadata.is_file() {
                *files += 1;
                *bytes += metadata.len();
            }
        }
    }
    let mut files = 0;
    let mut bytes = 0;
    walk(&library.join("echo"), &mut files, &mut bytes);
    (files, bytes)
}

/// S1: sixty seconds of an otherwise idle caught-up peer watch, compared with
/// the same fixture sitting idle with sync off. CPU and RSS are sampled from
/// this process only around each window.
#[tokio::test]
#[ignore = "manual LAN sync baseline measurement"]
async fn idle_cpu_benchmark() {
    let seconds = setting("ECHO_SYNC_PERF_IDLE_SECONDS", 60);
    let fixture = LanMergeFixture::new().await;
    fixture
        .provisioner
        .enroll_peer_snapshot(&fixture.client, &fixture.peer, &fixture.endpoint)
        .await
        .unwrap();

    let idle_rss_before = process_rss_bytes();
    let idle_network_before = loopback_bytes();
    let idle_cpu_before = process_cpu_time();
    tokio::time::sleep(Duration::from_secs(seconds as u64)).await;
    let idle_cpu = process_cpu_time()
        .zip(idle_cpu_before)
        .map(|(after, before)| after.checked_sub(before).unwrap_or_default());
    let idle_rss = process_rss_bytes();
    let idle_network = loopback_bytes()
        .zip(idle_network_before)
        .map(|(after, before)| {
            (
                after.0.saturating_sub(before.0),
                after.1.saturating_sub(before.1),
            )
        });

    let pulls_before = fixture.host_pulls.load(Ordering::Relaxed);
    let watch_rss_before = process_rss_bytes();
    let watch_network_before = loopback_bytes();
    let watch_cpu_before = process_cpu_time();
    let started = Instant::now();
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut watch_cycles = 0usize;
    while started.elapsed() < Duration::from_secs(seconds as u64) {
        let remaining = Duration::from_secs(seconds as u64)
            .saturating_sub(started.elapsed())
            .max(Duration::from_millis(1));
        // Match the production peer watch budget (`PEER_WATCH_BUDGET`, 25 s):
        // a healthy idle peer holds one long-poll at a time, it does not
        // re-connect every few seconds.
        let _ = fixture
            .provisioner
            .watch_peer_commits(
                &fixture.client,
                &fixture.peer,
                fixture.root,
                Arc::clone(&cancelled),
                remaining.min(Duration::from_secs(25)),
            )
            .await;
        watch_cycles += 1;
    }
    let watch_cpu = process_cpu_time()
        .zip(watch_cpu_before)
        .map(|(after, before)| after.checked_sub(before).unwrap_or_default());
    let watch_rss = process_rss_bytes();
    let watch_network = loopback_bytes()
        .zip(watch_network_before)
        .map(|(after, before)| {
            (
                after.0.saturating_sub(before.0),
                after.1.saturating_sub(before.1),
            )
        });
    let pulls = fixture.host_pulls.load(Ordering::Relaxed) - pulls_before;

    marker(serde_json::json!({
        "scenario": "S1",
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "seconds": seconds,
        "sync_off": {
            "cpu_ms": idle_cpu.map(|value| value.as_secs_f64() * 1_000.0),
            "cpu_percent_single_core": idle_cpu
                .map(|value| value.as_secs_f64() / seconds as f64 * 100.0),
            "rss_bytes": idle_rss,
            "rss_delta_bytes": idle_rss
                .zip(idle_rss_before)
                .map(|(after, before)| after.cast_signed() - before.cast_signed()),
            // Machine-wide loopback counters: other processes share the
            // interface, so these are an upper bound, not sync attribution.
            "machine_loopback_input_bytes": idle_network.map(|value| value.0),
            "machine_loopback_output_bytes": idle_network.map(|value| value.1),
        },
        "sync_on": {
            "cpu_ms": watch_cpu.map(|value| value.as_secs_f64() * 1_000.0),
            "cpu_percent_single_core": watch_cpu
                .map(|value| value.as_secs_f64() / seconds as f64 * 100.0),
            "rss_bytes": watch_rss,
            "rss_delta_bytes": watch_rss
                .zip(watch_rss_before)
                .map(|(after, before)| after.cast_signed() - before.cast_signed()),
            "machine_loopback_input_bytes": watch_network.map(|value| value.0),
            "machine_loopback_output_bytes": watch_network.map(|value| value.1),
            "watch_cycles": watch_cycles,
            // `host_pulls` counts `published_commits_after` reads, including
            // the 500 ms rechecks a held long-poll performs; it is not the
            // number of HTTP requests. The HTTP long-poll count is
            // `watch_cycles`.
            "host_commit_ledger_reads": pulls,
        },
    }));
}

/// S1-host: an idle host cycle, matching the production loop's 10 s fallback
/// cadence. The host has nothing remote to discover; this measures the cost of
/// its periodic confirm/publish/reconcile pass over 60 s.
#[tokio::test]
#[ignore = "manual LAN sync baseline measurement"]
async fn host_idle_benchmark() {
    use crate::sync_runtime::SyncCyclePort;

    let seconds = setting("ECHO_SYNC_PERF_IDLE_SECONDS", 60);
    let fixture = LanMergeFixture::new_for_host_role().await;
    let host_provisioner = fixture
        .host_provisioner
        .as_ref()
        .expect("host-role fixture builds a host provisioner");
    // One warm-up cycle: first-cycle cache/store initialization is not idle cost.
    host_provisioner
        .sync_now(SyncRole::Host)
        .expect("warm-up host cycle");

    let cpu_before = process_cpu_time();
    let rss_before = process_rss_bytes();
    let started = Instant::now();
    let mut cycle_wall = Vec::new();
    let mut cycles = 0usize;
    while started.elapsed() < Duration::from_secs(seconds as u64) {
        let cycle_started = Instant::now();
        host_provisioner
            .sync_now(SyncRole::Host)
            .expect("idle host cycle");
        cycle_wall.push(cycle_started.elapsed());
        cycles += 1;
        let remaining = Duration::from_secs(seconds as u64).saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        tokio::time::sleep(remaining.min(Duration::from_secs(10))).await;
    }
    let cpu = process_cpu_time()
        .zip(cpu_before)
        .map(|(after, before)| after.checked_sub(before).unwrap_or_default());
    let rss = process_rss_bytes();
    marker(serde_json::json!({
        "scenario": "S1-host",
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "seconds": seconds,
        "cycles": cycles,
        "cycle": distribution_ms(&cycle_wall),
        "cpu_ms": cpu.map(|value| value.as_secs_f64() * 1_000.0),
        "cpu_percent_single_core": cpu
            .map(|value| value.as_secs_f64() / seconds as f64 * 100.0),
        "rss_bytes": rss,
        "rss_delta_bytes": rss
            .zip(rss_before)
            .map(|(after, before)| after.cast_signed() - before.cast_signed()),
    }));
}

/// S2: repeated caught-up peer cycles. A caught-up cycle must write zero durable
/// transactions and keep the replica head unchanged.
#[tokio::test]
#[ignore = "manual LAN sync baseline measurement"]
async fn caught_up_cycle_benchmark() {
    let samples = setting("ECHO_SYNC_PERF_SAMPLES", 5).max(1);
    let fixture = LanMergeFixture::new().await;
    fixture
        .provisioner
        .merge_peer_library(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            &fixture.resources,
            fixture.root,
        )
        .await
        .unwrap();

    let mut elapsed = Vec::with_capacity(samples);
    let mut transactions = Vec::with_capacity(samples);
    let mut journal_bytes = Vec::with_capacity(samples);
    let mut pulls = Vec::with_capacity(samples);
    let mut heads = Vec::with_capacity(samples);
    let mut cycle_setup = Vec::with_capacity(samples);
    let replica_library = fixture.directory.path().join("peer");
    let cpu_before = process_cpu_time();
    let rss_before = process_rss_bytes();
    for _ in 0..samples {
        // Production builds a fresh `LanClient` and current-thread runtime per
        // peer cycle. Build and drop both on a plain thread: a tokio runtime
        // cannot be dropped from inside an async context, and `spawn_blocking`
        // threads stay inside the runtime's entered context.
        let certificate = fixture.host_certificate_der.clone();
        let token = fixture.bearer_token.clone();
        let setup = std::thread::spawn(move || {
            let setup_started = Instant::now();
            let client = LanClient::new(&certificate, token).expect("per-cycle LanClient");
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("per-cycle current-thread runtime");
            let elapsed = setup_started.elapsed();
            drop(client);
            drop(runtime);
            elapsed
        })
        .join()
        .expect("cycle setup thread");
        cycle_setup.push(setup);
        let before_head = replica_head(&fixture);
        let before_bytes = journal_stats(&replica_library).1;
        let before_pulls = fixture.host_pulls.load(Ordering::Relaxed);
        let started = Instant::now();
        fixture
            .provisioner
            .merge_peer_library(
                &fixture.client,
                &fixture.peer,
                &fixture.endpoint,
                &fixture.resources,
                fixture.root,
            )
            .await
            .unwrap();
        elapsed.push(started.elapsed());
        let after_head = replica_head(&fixture);
        let after_bytes = journal_stats(&replica_library).1;
        transactions.push(
            after_head
                .unwrap_or(0)
                .saturating_sub(before_head.unwrap_or(0)),
        );
        journal_bytes.push(after_bytes.saturating_sub(before_bytes));
        pulls.push(fixture.host_pulls.load(Ordering::Relaxed) - before_pulls);
        heads.push(after_head);
    }
    let cpu = process_cpu_time()
        .zip(cpu_before)
        .map(|(after, before)| after.checked_sub(before).unwrap_or_default());
    let rss = process_rss_bytes();
    marker(serde_json::json!({
        "scenario": "S2",
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "cycles": samples,
        "cycle": distribution_ms(&elapsed),
        "cycle_setup": distribution_ms(&cycle_setup),
        "cycle_cpu_total_ms": cpu.map(|value| value.as_secs_f64() * 1_000.0),
        "cycle_cpu_ms_per_cycle": cpu
            .map(|value| value.as_secs_f64() * 1_000.0 / samples as f64),
        "rss_delta_bytes": rss
            .zip(rss_before)
            .map(|(after, before)| after.cast_signed() - before.cast_signed()),
        "durable_transactions_written": transactions,
        "durable_journal_bytes_written": journal_bytes,
        "host_commit_ledger_reads": pulls,
        "replica_head_sequences": heads,
    }));
}

/// S4: host publications applied by a replica in single, small and large
/// batches, followed by one local-to-host publish cycle. Also measures the
/// watch wake-up latency (host publication -> peer observes the page).
#[tokio::test]
#[ignore = "manual LAN sync baseline measurement"]
#[allow(clippy::too_many_lines)]
async fn remote_apply_benchmark() {
    use echo_core::application::playlist::durable::DurableLibraryEdits;
    use echo_core::domain::ids::SongId;

    let fixture = LanMergeFixture::new().await;
    fixture
        .provisioner
        .merge_peer_library(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            &fixture.resources,
            fixture.root,
        )
        .await
        .unwrap();
    // A remote apply is journal-only; the next cycle's incremental catch-up
    // materializes it. Run one untimed caught-up cycle so the first measured
    // batch below reports its own apply instead of the warm-up song's deferred
    // materialization.
    fixture
        .provisioner
        .merge_peer_library(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            &fixture.resources,
            fixture.root,
        )
        .await
        .unwrap();

    let batch_sizes = std::env::var("ECHO_SYNC_PERF_APPLY_BATCHES")
        .unwrap_or_else(|_| "1,8,64".to_owned())
        .split(',')
        .map(|value| value.parse::<usize>().expect("apply batch size"))
        .collect::<Vec<_>>();
    let mut previous = fixture.host_mutation;
    let mut sequence = 2u64;
    let mut rows = Vec::new();
    let replica_library = fixture.directory.path().join("peer");
    for batch in batch_sizes {
        for _ in 0..batch {
            let (_, mutation) = publish_test_song(
                &fixture.host,
                fixture.peer.binding,
                SongId::new(),
                sequence,
                Some(previous),
                vec![],
            );
            previous = mutation;
            sequence += 1;
        }
        let before_head = replica_head(&fixture);
        let before_bytes = journal_stats(&replica_library).1;
        let before_pulls = fixture.host_pulls.load(Ordering::Relaxed);
        let started = Instant::now();
        fixture
            .provisioner
            .merge_peer_library(
                &fixture.client,
                &fixture.peer,
                &fixture.endpoint,
                &fixture.resources,
                fixture.root,
            )
            .await
            .unwrap();
        let wall = started.elapsed();
        let after_head = replica_head(&fixture);
        let applied_bytes = journal_stats(&replica_library).1;
        // The measured cycle applied the batch to the journal only. This
        // caught-up cycle has no new host commits, so its wall is the deferred
        // projection/materialization work caused by the batch above.
        let catch_up_started = Instant::now();
        fixture
            .provisioner
            .merge_peer_library(
                &fixture.client,
                &fixture.peer,
                &fixture.endpoint,
                &fixture.resources,
                fixture.root,
            )
            .await
            .unwrap();
        let catch_up = catch_up_started.elapsed();
        let after_bytes = journal_stats(&replica_library).1;
        rows.push(serde_json::json!({
            "batch": batch,
            "wall_ms": wall.as_secs_f64() * 1_000.0,
            "deferred_catch_up_ms": catch_up.as_secs_f64() * 1_000.0,
            "durable_transactions_written": after_head.unwrap_or(0).saturating_sub(before_head.unwrap_or(0)),
            "replica_head_before": before_head,
            "replica_head_after_apply": after_head,
            "apply_journal_bytes_written": applied_bytes.saturating_sub(before_bytes),
            "deferred_journal_bytes_written": after_bytes.saturating_sub(applied_bytes),
            "host_commit_page_requests": fixture.host_pulls.load(Ordering::Relaxed) - before_pulls,
        }));
    }

    // Wake-up latency: publish once while a watch is held, measure until the
    // page is observed, then apply it so the next sample starts from the head.
    // The spec's "discovered and applied in about one second" is the sum of
    // the watch latency and this apply wall.
    let mut latency = Vec::new();
    let mut watch_apply = Vec::new();
    let mut watch_follow_up = Vec::new();
    for _ in 0..setting("ECHO_SYNC_PERF_WATCH_SAMPLES", 3) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let published_at = Arc::new(Mutex::new(None::<Instant>));
        let instant_cell = Arc::clone(&published_at);
        let ((), outcome) = tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let committed = Instant::now();
                let (_, mutation) = publish_test_song(
                    &fixture.host,
                    fixture.peer.binding,
                    SongId::new(),
                    sequence,
                    Some(previous),
                    vec![],
                );
                previous = mutation;
                sequence += 1;
                *instant_cell
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(committed);
            },
            fixture.provisioner.watch_peer_commits(
                &fixture.client,
                &fixture.peer,
                fixture.root,
                cancelled,
                Duration::from_secs(30),
            ),
        );
        outcome.unwrap();
        latency.push(
            published_at
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .expect("publish timestamp")
                .elapsed(),
        );
        let apply_started = Instant::now();
        fixture
            .provisioner
            .merge_peer_library(
                &fixture.client,
                &fixture.peer,
                &fixture.endpoint,
                &fixture.resources,
                fixture.root,
            )
            .await
            .unwrap();
        watch_apply.push(apply_started.elapsed());
        let follow_up_started = Instant::now();
        fixture
            .provisioner
            .merge_peer_library(
                &fixture.client,
                &fixture.peer,
                &fixture.endpoint,
                &fixture.resources,
                fixture.root,
            )
            .await
            .unwrap();
        watch_follow_up.push(follow_up_started.elapsed());
    }

    // Subsequent local publish: a replica playlist created locally and pushed.
    let deps = &fixture.provisioner.scan_deps;
    let edits = DurableLibraryEdits {
        control: deps.control.as_ref(),
        songs: deps.songs.as_ref(),
        playlists: deps.playlists.as_ref(),
        unit: deps.uow.as_ref(),
        device: deps.device_id.current_device_id(),
    };
    edits
        .create_playlist(fixture.root, "LAN sync baseline publish")
        .unwrap();
    let before_head = replica_head(&fixture);
    let started = Instant::now();
    fixture
        .provisioner
        .merge_peer_library(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            &fixture.resources,
            fixture.root,
        )
        .await
        .unwrap();
    let publish_wall = started.elapsed();
    let after_head = replica_head(&fixture);

    marker(serde_json::json!({
        "scenario": "S4",
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "apply_batches": rows,
        "watch_latency": distribution_ms(&latency),
        "watch_apply": distribution_ms(&watch_apply),
        "watch_apply_follow_up": distribution_ms(&watch_follow_up),
        "subsequent_local_publish": {
            "wall_ms": publish_wall.as_secs_f64() * 1_000.0,
            "durable_transactions_written": after_head.unwrap_or(0).saturating_sub(before_head.unwrap_or(0)),
        },
    }));
}

/// S5: chunked resource upload and download through the real host resource
/// store, measured at 50 MiB and a configurable large size (default 512 MiB).
#[tokio::test]
#[ignore = "manual LAN sync baseline measurement"]
async fn resource_transfer_benchmark() {
    use echo_sync::protocol::ResourceRefDto;
    use echo_sync::resource_transfer::PrepareResource;
    use std::io::Write;

    fn fixture_file(path: &std::path::Path, bytes: usize) -> (String, &'static str) {
        let mut file = std::fs::File::create(path).expect("create resource fixture");
        let mut hasher = blake3::Hasher::new();
        let chunk = vec![0x5a_u8; 4 * 1024 * 1024];
        let mut remaining = bytes;
        while remaining > 0 {
            let take = remaining.min(chunk.len());
            file.write_all(&chunk[..take])
                .expect("write resource fixture");
            hasher.update(&chunk[..take]);
            remaining -= take;
        }
        file.sync_all().expect("sync resource fixture");
        (hasher.finalize().to_hex().to_string(), "audio/flac")
    }

    let medium_mb = setting("ECHO_SYNC_PERF_RESOURCE_MEDIUM_MB", 50);
    let large_mb = setting("ECHO_SYNC_PERF_RESOURCE_LARGE_MB", 512);
    let fixture = LanMergeFixture::new().await;
    let owner = DeviceId::from_uuid(fixture.replica.current_device_id().as_uuid());
    let mut rows = Vec::new();
    for (label, megabytes) in [("medium", medium_mb), ("large", large_mb)] {
        let path = fixture
            .directory
            .path()
            .join(format!("perf-resource-{label}.flac"));
        let (content_hash, media_type) = fixture_file(&path, megabytes * 1024 * 1024);
        let request = PrepareResource {
            binding: fixture.peer.binding,
            resource: ResourceRefDto {
                kind: SharedResourceKind::Audio,
                content_hash,
                length: (megabytes * 1024 * 1024) as u64,
                media_type: media_type.to_owned(),
                relative_path: format!("media/perf-resource-{label}.flac"),
            },
        };
        let upload_started = Instant::now();
        let uploaded = fixture
            .client
            .upload_resource_file(&fixture.endpoint, &request, path)
            .await
            .expect("upload resource fixture");
        let upload = upload_started.elapsed();
        let download_started = Instant::now();
        let download_store: Arc<dyn ResourceTransferPort> = fixture.resources.clone();
        let downloaded = fixture
            .client
            .download_resource(&fixture.endpoint, owner, &request, download_store)
            .await
            .expect("download resource fixture");
        let download = download_started.elapsed();
        let chunk_bytes = echo_sync::protocol::MAX_RESOURCE_CHUNK_BYTES as u64;
        let chunks = request.resource.length.div_ceil(chunk_bytes);
        rows.push(serde_json::json!({
            "label": label,
            "bytes": request.resource.length,
            "upload_ms": upload.as_secs_f64() * 1_000.0,
            "upload_mb_per_second": megabytes as f64 / upload.as_secs_f64(),
            "download_ms": download.as_secs_f64() * 1_000.0,
            "download_mb_per_second": megabytes as f64 / download.as_secs_f64(),
            "chunks": chunks,
            "upload_requests": chunks + 2,
            "download_requests": chunks + 1,
            "upload_complete": uploaded.complete,
            "download_complete": downloaded.complete,
        }));
    }
    marker(serde_json::json!({
        "scenario": "S5",
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "chunk_bytes": echo_sync::protocol::MAX_RESOURCE_CHUNK_BYTES,
        "transfers": rows,
        "connection_note": "one LanClient reqwest pool per fixture; TLS handshakes are not exposed by the client",
    }));
}

/// S6: first snapshot pagination into an empty replica, measured page by page
/// with the same `LanClient` calls `enroll_peer_snapshot` performs.
#[tokio::test]
#[ignore = "manual LAN sync baseline measurement"]
async fn first_snapshot_pagination_benchmark() {
    use echo_core::domain::ids::SongId;

    let songs = setting("ECHO_SYNC_PERF_SNAPSHOT_SONGS", 300).max(2);
    let fixture = LanMergeFixture::new().await;
    let mut previous = fixture.host_mutation;
    for sequence in 2..=songs as u64 {
        let (_, mutation) = publish_test_song(
            &fixture.host,
            fixture.peer.binding,
            SongId::new(),
            sequence,
            Some(previous),
            vec![],
        );
        previous = mutation;
    }

    let started = Instant::now();
    let mut page = fixture
        .client
        .begin_snapshot(&fixture.endpoint, 128)
        .await
        .unwrap();
    let mut pages = 0usize;
    let mut objects = 0usize;
    let mut wire_bytes = 0usize;
    loop {
        pages += 1;
        objects += page.objects.len();
        wire_bytes += serde_json::to_vec(&page).expect("snapshot page JSON").len();
        let applied = LanClient::apply_snapshot_page(
            &page,
            fixture.peer.host_device_id,
            fixture.replica.as_ref(),
        )
        .expect("apply snapshot page");
        let Some(next) = applied.next_page_index else {
            break;
        };
        page = fixture
            .client
            .pull_snapshot_page(&fixture.endpoint, &page.snapshot_token, next)
            .await
            .unwrap();
    }
    let wall = started.elapsed();
    marker(serde_json::json!({
        "scenario": "S6",
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "host_songs": songs,
        "page_size": 128,
        "pages": pages,
        "objects": objects,
        "page_json_bytes": wire_bytes,
        "wall_ms": wall.as_secs_f64() * 1_000.0,
        "replica_enrollment_complete": fixture
            .replica
            .replica_enrollment_complete(fixture.peer.host_device_id)
            .unwrap(),
    }));
}

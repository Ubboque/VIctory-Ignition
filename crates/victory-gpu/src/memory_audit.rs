//! Committed-versus-used memory audit. One compact set of lines every 30 s,
//! assembled from what each owner actually measures. Nothing an owner does
//! not expose is guessed: it prints `n/a`. A resident shortfall is
//! `not_resident_now`, never proof that a byte was `never_used`.
//!
//! The memory registry has four INDEPENDENT axes, and these lines keep them
//! separate instead of deriving one from another:
//!   * Authority: CPU | GPU | coherent.
//!   * Backing: Unbacked | committing | backed | retiring.
//!   * Temperature: Cold | warm | hot.
//!   * Lifetime: Referenced, in-flight and reclaimable are independent
//!     predicates, NOT mutually exclusive states: a range can be referenced
//!     and in-flight at once. Reference count and outstanding fence
//!     dependencies are logged separately where an owner exposes them; this
//!     audit never collapses them into one lifetime state.
//! Hot never replaces CPU/GPU authority: a range can be hot and
//! GPU-authoritative at once. `com` reports backing only; `tch` and
//! `idle_ms` are access measurements, not temperature labels; `free` is
//! unused capacity; `dup` is redundant backing; `reclaim` is only what an
//! owner explicitly reports as safely reclaimable. In particular,
//! `committed - touched` is never printed or implied to be reclaimable.
//!
//! A future fault handler that releases locks for a fence wait MUST re-check
//! that the range still has the SAME backing generation before completing
//! the fixup. `generation_mismatches` counts failed rechecks; no handler is
//! implemented here.
//!
//! The committed ledger is non-overlapping: pool blocks own pooled backing,
//! subsystem pieces inside a pool report committed 0, and direct committed
//! allocations are assigned once. Mapped title page pool and file mappings
//! are not private commitment: excluded from the ledger, shown only as
//! reserved/mapped. `memtel::ALIVE` and `by_site` are call-site attribution
//! only and are NEVER added on top of pool blocks. Duplicate/redundant bytes
//! are a separate metric, excluded from `sum_owners`; no savings are claimed.
//! The private kinds of `copystat::memory_map_audit()` are the independent
//! cross-check by kind.
//!
//! This module is diagnostics-only (see `lib.rs`) and is driven by the
//! existing 15 s memory line in `memtel::log_due`, which it self-throttles.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// One owner's eight audit quantities. Byte fields arrive in bytes and are
/// formatted as whole MB; `idle_ms` is time in milliseconds. Each field is
/// one axis or one explicitly measured quantity, never a deduction from
/// another field.
struct Owner {
    name: &'static str,
    /// Reserved bytes (an owner's allocated capacity where that is what it
    /// calls the quantity).
    reserved: Option<u64>,
    /// Committed bytes (an owner's occupied bytes where that is what it
    /// calls the quantity).
    committed: Option<u64>,
    /// Resident bytes now; sampled for the VA map, working set for the OS.
    resident: Option<u64>,
    /// Bytes actually accessed/touched.
    touched: Option<u64>,
    /// Time since the last access, in ms.
    idle_ms: Option<u64>,
    /// Bytes backed more than once.
    duplicate: Option<u64>,
    /// Allocated but unused heap capacity.
    free: Option<u64>,
    /// Bytes the owner explicitly reports as safely reclaimable; never
    /// derived from committed minus touched.
    eligible: Option<u64>,
    /// Extra, explicitly labelled numbers that do not fit the eight fields.
    note: String,
}

fn mb(v: u64) -> String {
    (v >> 20).to_string()
}

fn fmt_mb(v: Option<u64>) -> String {
    v.map(mb).unwrap_or_else(|| "n/a".into())
}

fn fmt_ms(v: Option<u64>) -> String {
    v.map(|v| v.to_string()).unwrap_or_else(|| "n/a".into())
}

fn sum_bytes(it: impl Iterator<Item = u64>) -> u64 {
    it.fold(0u64, |sum, v| sum.saturating_add(v))
}

/// The one line format for every owner: same eight slots, `n/a` where the
/// owner has no such measurement.
fn line(o: &Owner) -> String {
    let note = if o.note.is_empty() { String::new() } else { format!(" ({})", o.note) };
    format!(
        "memory audit {}: res={} com={} now={} tch={} idle_ms={} dup={} free={} reclaim={}{}",
        o.name,
        fmt_mb(o.reserved),
        fmt_mb(o.committed),
        fmt_mb(o.resident),
        fmt_mb(o.touched),
        fmt_ms(o.idle_ms),
        fmt_mb(o.duplicate),
        fmt_mb(o.free),
        fmt_mb(o.eligible),
        note,
    )
}

/// The three independent "spare space" measures: unused capacity, redundant
/// backing, and owner-reported safe reclamation. None is derived from
/// `committed - touched`.
struct Separation {
    unused_capacity_mb: u64,
    redundant_backing_mb: u64,
    safe_reclaim_mb: u64,
}

fn separation_line(s: &Separation) -> String {
    format!(
        "memory audit independence: unused_capacity={} MB, redundant_backing={} MB, \
         safe_reclaim={} MB (owner-reported, independent; not committed minus touched)",
        s.unused_capacity_mb, s.redundant_backing_mb, s.safe_reclaim_mb
    )
}

/// Non-overlapping committed ledger. `sum_owners` counts pool backing once
/// and direct allocations once; mapped/file kinds are not private commitment.
struct Ledger {
    sum_owners_bytes: u64,
    os_committed_bytes: u64,
    va_private_bytes: u64,
    va_mapped_bytes: u64,
}

fn ledger_line(l: &Ledger) -> String {
    let unattributed = l.os_committed_bytes.saturating_sub(l.sum_owners_bytes);
    format!(
        "memory audit committed ledger: sum_owners={} MB, os_committed={} MB, \
         unattributed={} MB (os_committed - sum_owners, saturating), \
         va_private={} MB (kinds 0,3,4,5,6,7), va_mapped={} MB excluded (kinds 1,2,8,9); \
         overlap_guard: pool blocks own backing, subsystem pieces inside a pool and \
         memtel ALIVE/by_site are attribution only and NOT additive with pool blocks, \
         duplicate bytes are excluded from sum_owners, no savings claimed",
        l.sum_owners_bytes >> 20,
        l.os_committed_bytes >> 20,
        unattributed >> 20,
        l.va_private_bytes >> 20,
        l.va_mapped_bytes >> 20,
    )
}

/// Kinds 0,3,4,5,6,7 are private commitment; 1,2,8,9 are mapped views,
/// file mappings or images and are not part of `os_committed`.
fn va_is_private(kind: usize) -> bool {
    matches!(kind, 0 | 3 | 4 | 5 | 6 | 7)
}

/// `copystat::memory_map_audit()` as an independent cross-check, by kind.
fn va_line(a: [[u64; 3]; 10]) -> String {
    let text: Vec<String> = (0..10)
        .map(|k| format!("{}={} MB{}", k, a[k][1] >> 20, if va_is_private(k) { " P" } else { " M" }))
        .collect();
    format!(
        "memory audit va cross-check by kind (committed MB; P=private counted by OS, M=mapped excluded): {}",
        text.join(", ")
    )
}

/// Demand-driven risk counters, fetched from `memtel` plus a fault rate with
/// its unit written out. Zero is the normal case until a handler exists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Demand {
    first_access_faults: u64,
    first_access_faults_delta: u64,
    fault_rate: String,
    cpu_backing_avoided_bytes: u64,
    gpu_readbacks: u64,
    gpu_readback_total_ns: u64,
    gpu_readback_max_ns: u64,
    fault_handler_total_ns: u64,
    fault_handler_max_ns: u64,
    handler_lock_contention: u64,
    commit_count: u64,
    decommit_count: u64,
    net_committed_delta_bytes: i64,
    reentrant_fault_count: u64,
    overlapping_fixup_count: u64,
    conflict_count: u64,
    generation_mismatches: u64,
}

/// One compact line with explicit units for every demand-driven quantity.
fn demand_line(d: &Demand) -> String {
    format!(
        "memory audit demand-driven risk: first_access_faults={} count (window +{} count, rate {}), \
         cpu_backing_not_allocated={} MB cumulative counter (no savings claimed), \
         gpu_readbacks={} count in window (total {} ns, max {} ns), \
         fault_handler_total={} ns fault_handler_max={} ns (window; lock_contention {} count), \
         commits={} count decommits={} count net_committed_delta={} bytes, \
         reentrant_faults={} count overlapping_fixups={} count conflicts={} count \
         generation_mismatches={} count cumulative; generation must be rechecked after a fence wait",
        d.first_access_faults,
        d.first_access_faults_delta,
        d.fault_rate,
        d.cpu_backing_avoided_bytes >> 20,
        d.gpu_readbacks,
        d.gpu_readback_total_ns,
        d.gpu_readback_max_ns,
        d.fault_handler_total_ns,
        d.fault_handler_max_ns,
        d.handler_lock_contention,
        d.commit_count,
        d.decommit_count,
        d.net_committed_delta_bytes,
        d.reentrant_fault_count,
        d.overlapping_fixup_count,
        d.conflict_count,
        d.generation_mismatches,
    )
}

/// Per-frame rate when draw counts moved; faults/sec when they did not.
fn fault_rate(delta: u64, frames: u64, elapsed_ms: u64) -> String {
    if frames > 0 {
        format!("{:.3} faults/frame", delta as f64 / frames as f64)
    } else if elapsed_ms > 0 {
        format!("{} faults/s", delta.saturating_mul(1000) / elapsed_ms)
    } else {
        "n/a (no window)".into()
    }
}

fn demand_from(s: &crate::memtel::DemandSnapshot, rate: String) -> Demand {
    Demand {
        first_access_faults: s.first_access_faults,
        first_access_faults_delta: s.first_access_faults_delta,
        fault_rate: rate,
        cpu_backing_avoided_bytes: s.cpu_backing_avoided_bytes,
        gpu_readbacks: s.gpu_readbacks,
        gpu_readback_total_ns: s.gpu_readback_total_ns,
        gpu_readback_max_ns: s.gpu_readback_max_ns,
        fault_handler_total_ns: s.fault_handler_total_ns,
        fault_handler_max_ns: s.fault_handler_max_ns,
        handler_lock_contention: s.fault_handler_lock_contention,
        commit_count: s.commit_count,
        decommit_count: s.decommit_count,
        net_committed_delta_bytes: s.net_committed_delta_bytes,
        reentrant_fault_count: s.reentrant_fault_count,
        overlapping_fixup_count: s.overlapping_fixup_count,
        conflict_count: s.conflict_count,
        generation_mismatches: s.generation_mismatches,
    }
}

/// `pool::audit_blocks` order: TEXTURE, STAGING, SHARED, MAPPED; fields
/// `[allocated, occupied, free, touched, resting, eligible, oldest_idle_ms]`.
/// The whole allocated block is committed backing, so `com` is field 0;
/// `occupied` (field 1) overlaps it and is shown only in the note.
fn owner_from_pool(name: &'static str, a: [u64; 7]) -> Owner {
    Owner {
        name,
        reserved: Some(a[0]),
        committed: Some(a[0]),
        resident: None,
        // `used_to` high-water, overlapping occupied rather than adding.
        touched: Some(a[3]),
        // The oldest idle time of the pool, not every block's last access.
        idle_ms: Some(a[6]),
        duplicate: None,
        free: Some(a[2]),
        eligible: Some(a[5]),
        note: format!(
            "pool occupied={} MB (overlaps com), resting_raw={}, oldest idle",
            a[1] >> 20,
            a[4]
        ),
    }
}

/// `resource`/`texture`/`detile`/`host::audit_memory` fields as the owners
/// document them: `[capacity, committed, occupied, idle, reclaimable,
/// last-use age ms]`. `capacity` is a high-water mark, `occupied` is the
/// used subset of committed, and pool pieces are already excluded from
/// field 1 by those owners.
fn owner_from_six(name: &'static str, a: [u64; 6]) -> Owner {
    Owner {
        name,
        reserved: Some(a[0]),
        committed: Some(a[1]),
        resident: None,
        touched: Some(a[2]),
        idle_ms: Some(a[5]),
        duplicate: None,
        free: None,
        eligible: Some(a[4]),
        // The meaning of `idle` is the owner's own; do not relabel it here.
        note: format!("idle_raw={}", a[3]),
    }
}

/// `shadow::audit_duplicates`: BUFFERS count/bytes, LOOSE count/bytes,
/// EXACT count/bytes, by-address count/bytes, card bytes charged (including
/// reserved hash bytes), card hash/bookkeeping bytes, duplicate bytes,
/// idle-unheld bytes.
fn owner_from_shadow(a: [u64; 12]) -> Owner {
    Owner {
        name: "shadow duplicate backing",
        reserved: None,
        committed: None,
        resident: None,
        touched: None,
        idle_ms: None,
        duplicate: Some(a[10]),
        free: None,
        // "Idle and unheld" is a candidate, not a certified safe reclaim.
        eligible: None,
        note: format!(
            "buffers {}/{} MB, loose {}/{} MB, exact {}/{} MB, by-address {}/{} MB, \
             card_charged={} MB, card_hashes_and_ranges={} MB, idle_unheld={} MB (not claimed safe to reclaim)",
            a[0],
            a[1] >> 20,
            a[2],
            a[3] >> 20,
            a[4],
            a[5] >> 20,
            a[6],
            a[7] >> 20,
            a[8] >> 20,
            a[9] >> 20,
            a[11] >> 20,
        ),
    }
}

/// `copystat::memory_map_audit` ten kinds, fields
/// `[reserved, committed, sampled_resident]` bytes. Summed into one owner
/// line; the per-kind breakdown stays in copystat's own walk line.
fn owner_from_map(a: [[u64; 3]; 10]) -> Owner {
    let mut sum = [0u64; 3];
    for kind in &a {
        for (s, v) in sum.iter_mut().zip(kind) {
            *s = s.saturating_add(*v);
        }
    }
    // All zero means the first walk has not finished; not a measurement.
    let have = sum.iter().any(|&v| v != 0);
    Owner {
        name: "va map (10 kinds)",
        reserved: have.then_some(sum[0]),
        committed: have.then_some(sum[1]),
        resident: have.then_some(sum[2]),
        touched: None,
        idle_ms: None,
        duplicate: None,
        free: None,
        eligible: None,
        note: "resident sampled one page in sixteen".into(),
    }
}

/// The OS view: committed and resident are process-wide and non-additive
/// with the owners above.
fn owner_from_os(s: &crate::memtel::ProcessMemSnapshot) -> Owner {
    Owner {
        name: "os process",
        reserved: None,
        committed: Some(s.committed_bytes),
        resident: Some(s.working_set_bytes),
        touched: None,
        idle_ms: None,
        duplicate: None,
        free: None,
        eligible: None,
        note: format!(
            "page_faults={} (+{}, {}/s); working set is not_resident_now, not never_used",
            s.page_faults, s.page_fault_delta, s.page_faults_per_sec
        ),
    }
}

/// Called by `memtel::log_due` on its existing 15 s gate; this runs at most
/// once in 30 s. Measurement and logging only: no walk of its own beyond
/// copystat's cached snapshot, no waits, no changes to memory held.
pub(crate) fn log_due() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Relaxed);
    if now < last + 30_000 || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    tracing::info!(
        "memory audit every 30 s (MB except ms; four independent axes: authority=CPU/GPU/coherent, \
         backing=Unbacked/committing/backed/retiring, temperature=Cold/warm/hot, \
         lifetime=Referenced/in-flight/reclaimable are independent predicates, not exclusive states; \
         hot does not replace CPU/GPU authority; \
         res=reserved bytes, com=committed backing bytes, now=resident now, tch=touched bytes \
         (not temperature), idle_ms=time since last access (not temperature), \
         dup=redundant backing bytes, free=allocated unused capacity, \
         reclaim=owner-reported safely reclaimable bytes only, never committed minus touched; \
         n/a=owner does not expose it; a resident shortfall is not_resident_now, not never_used)"
    );
    let blocks = crate::pool::audit_blocks();
    let shadow = crate::shadow::audit_duplicates();
    let sixes = [
        ("resource", crate::resource::audit_memory()),
        ("texture", crate::texture::audit_memory()),
        ("alias scratch (table)", crate::texture::audit_scratch()),
        ("detile", crate::detile::audit_memory()),
        ("host", crate::host::audit_memory()),
    ];
    for (i, name) in ["texture", "staging", "shared", "mapped"].into_iter().enumerate() {
        tracing::info!("{}", line(&owner_from_pool(name, blocks[i])));
    }
    tracing::info!("{}", line(&owner_from_shadow(shadow)));
    for &(name, a) in &sixes {
        tracing::info!("{}", line(&owner_from_six(name, a)));
    }
    // The three "spare space" notions are independent: capacity nobody is
    // using, backing held more than once, and bytes an owner says are safe
    // to reclaim. Never subtract touched from committed to make the last.
    tracing::info!(
        "{}",
        separation_line(&Separation {
            unused_capacity_mb: sum_bytes(blocks.iter().map(|a| a[2])) >> 20,
            redundant_backing_mb: shadow[10] >> 20,
            safe_reclaim_mb: (sum_bytes(blocks.iter().map(|a| a[5]))
                .saturating_add(sum_bytes(sixes.iter().map(|a| a.1[4]))))
                >> 20,
        })
    );
    let va = crate::copystat::memory_map_audit();
    tracing::info!("{}", line(&owner_from_map(va)));
    tracing::info!("{}", va_line(va));
    let snap = crate::memtel::query_process_mem(None, 0);
    tracing::info!("{}", line(&owner_from_os(&snap)));
    // Non-overlapping ledger: pool blocks own their whole committed backing;
    // direct owner audits add only allocations those owners made themselves.
    // `memtel::alive()` is deliberately absent: it includes placed resources
    // cut from those same pool blocks and would double-count them.
    let sum_owners = sum_bytes(blocks.iter().map(|a| a[0]))
        .saturating_add(sum_bytes(sixes.iter().map(|a| a.1[1])));
    let va_private = sum_bytes((0..10).filter(|&k| va_is_private(k)).map(|k| va[k][1]));
    let va_mapped = sum_bytes((0..10).filter(|&k| !va_is_private(k)).map(|k| va[k][0]));
    tracing::info!(
        "{}",
        ledger_line(&Ledger {
            sum_owners_bytes: sum_owners,
            os_committed_bytes: snap.committed_bytes,
            va_private_bytes: va_private,
            va_mapped_bytes: va_mapped,
        })
    );
    tracing::info!(
        "memory audit lifetime: referenced=n/a (only per-object host::references is available), \
         in_flight_fences=n/a (no aggregate outstanding-fence counter); they are independent \
         predicates, not mutually exclusive states, and this audit does not collapse them"
    );
    static LAST_DRAWN: AtomicU64 = AtomicU64::new(0);
    let demand = crate::memtel::demand_snapshot();
    let drawn = crate::draw::drawn();
    let last_drawn = LAST_DRAWN.load(Relaxed);
    LAST_DRAWN.store(drawn, Relaxed);
    let frames = drawn.saturating_sub(last_drawn);
    let elapsed_ms = if last == 0 { 0 } else { now.saturating_sub(last) };
    let rate = fault_rate(demand.first_access_faults_delta, frames, elapsed_ms);
    tracing::info!("{}", demand_line(&demand_from(&demand, rate)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatter_handles_zero_arrays() {
        let pool = line(&owner_from_pool("texture", [0; 7]));
        assert!(pool.contains("memory audit texture"));
        assert!(pool.contains("now=n/a"));
        assert!(pool.contains("dup=n/a"));
        let six = line(&owner_from_six("resource", [0; 6]));
        assert!(six.contains("res=0"));
        assert!(six.contains("free=n/a"));
        let shadow = line(&owner_from_shadow([0; 12]));
        assert!(shadow.contains("dup=0"));
        assert!(shadow.contains("reclaim=n/a"));
        let map = line(&owner_from_map([[0; 3]; 10]));
        assert!(map.contains("res=n/a"));
        assert!(map.contains("com=n/a"));
        let os = line(&owner_from_os(&crate::memtel::ProcessMemSnapshot::default()));
        assert!(os.contains("res=n/a"));
    }

    #[test]
    fn formatter_handles_non_zero_arrays() {
        let pool = line(&owner_from_pool(
            "mapped",
            [10 << 20, 8 << 20, 2 << 20, 4 << 20, 1 << 20, 3 << 20, 1234],
        ));
        assert!(pool.contains("res=10"));
        assert!(pool.contains("com=10"));
        assert!(pool.contains("pool occupied=8 MB"));
        assert!(pool.contains("tch=4"));
        assert!(pool.contains("free=2"));
        assert!(pool.contains("reclaim=3"));
        assert!(pool.contains("idle_ms=1234"));
        let six = line(&owner_from_six("host", [1 << 20, 2 << 20, 3 << 20, 7, 4 << 20, 99]));
        assert!(six.contains("res=1"));
        assert!(six.contains("com=2"));
        assert!(six.contains("tch=3"));
        assert!(six.contains("reclaim=4"));
        assert!(six.contains("idle_ms=99"));
        assert!(six.contains("idle_raw=7"));
        let shadow = line(&owner_from_shadow([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11 << 20, 12 << 20]));
        assert!(shadow.contains("dup=11"));
        assert!(shadow.contains("idle_unheld=12 MB"));
        let mut map = [[0u64; 3]; 10];
        map[2] = [4 << 20, 3 << 20, 1 << 20];
        let map = line(&owner_from_map(map));
        assert!(map.contains("res=4"));
        assert!(map.contains("com=3"));
        assert!(map.contains("now=1"));
    }

    #[test]
    fn demand_formatter_handles_zero_values() {
        let text = demand_line(&Demand::default());
        assert!(text.contains("memory audit demand-driven risk"));
        assert!(text.contains("first_access_faults=0 count"));
        assert!(text.contains("gpu_readbacks=0 count"));
        assert!(text.contains("fault_handler_total=0 ns"));
        assert!(text.contains("net_committed_delta=0 bytes"));
        assert!(text.contains("conflicts=0 count"));
        assert!(text.contains("generation_mismatches=0 count"));
    }

    #[test]
    fn demand_formatter_handles_non_zero_values() {
        let d = Demand {
            first_access_faults: 12,
            first_access_faults_delta: 3,
            fault_rate: "1.500 faults/frame".into(),
            cpu_backing_avoided_bytes: 5 << 20,
            gpu_readbacks: 7,
            gpu_readback_total_ns: 9_000,
            gpu_readback_max_ns: 2_000,
            fault_handler_total_ns: 8_000,
            fault_handler_max_ns: 3_000,
            handler_lock_contention: 4,
            commit_count: 6,
            decommit_count: 2,
            net_committed_delta_bytes: 4 << 20,
            reentrant_fault_count: 1,
            overlapping_fixup_count: 2,
            conflict_count: 3,
            generation_mismatches: 9,
        };
        let text = demand_line(&d);
        assert!(text.contains("first_access_faults=12 count"));
        assert!(text.contains("rate 1.500 faults/frame"));
        assert!(text.contains("cpu_backing_not_allocated=5 MB"));
        assert!(text.contains("gpu_readbacks=7 count"));
        assert!(text.contains("total 9000 ns, max 2000 ns"));
        assert!(text.contains("fault_handler_total=8000 ns fault_handler_max=3000 ns"));
        assert!(text.contains("net_committed_delta=4194304 bytes"));
        assert!(text.contains("reentrant_faults=1 count"));
        assert!(text.contains("conflicts=3 count"));
        assert!(text.contains("generation_mismatches=9 count"));
        assert!(text.contains("generation must be rechecked after a fence wait"));
    }

    #[test]
    fn fault_rate_falls_back_to_seconds_without_draws() {
        assert_eq!(fault_rate(30, 10, 1_000), "3.000 faults/frame");
        assert_eq!(fault_rate(30, 0, 3_000), "10 faults/s");
        assert_eq!(fault_rate(0, 0, 0), "n/a (no window)");
    }

    #[test]
    fn separation_formatter_keeps_the_three_measures_apart() {
        let zero = separation_line(&Separation {
            unused_capacity_mb: 0,
            redundant_backing_mb: 0,
            safe_reclaim_mb: 0,
        });
        assert!(zero.contains("unused_capacity=0 MB"));
        assert!(zero.contains("not committed minus touched"));
        let some = separation_line(&Separation {
            unused_capacity_mb: 2,
            redundant_backing_mb: 3,
            safe_reclaim_mb: 4,
        });
        assert!(some.contains("unused_capacity=2 MB"));
        assert!(some.contains("redundant_backing=3 MB"));
        assert!(some.contains("safe_reclaim=4 MB"));
    }

    #[test]
    fn ledger_formatter_reconciles_and_guards_overlap() {
        let zero = ledger_line(&Ledger {
            sum_owners_bytes: 0,
            os_committed_bytes: 0,
            va_private_bytes: 0,
            va_mapped_bytes: 0,
        });
        assert!(zero.contains("sum_owners=0 MB"));
        assert!(zero.contains("unattributed=0 MB"));
        let some = ledger_line(&Ledger {
            sum_owners_bytes: 4 << 20,
            os_committed_bytes: 7 << 20,
            va_private_bytes: 6 << 20,
            va_mapped_bytes: 9 << 20,
        });
        assert!(some.contains("sum_owners=4 MB"));
        assert!(some.contains("os_committed=7 MB"));
        assert!(some.contains("unattributed=3 MB"));
        assert!(some.contains("va_private=6 MB"));
        assert!(some.contains("va_mapped=9 MB excluded"));
        assert!(some.contains("NOT additive"));
        assert!(some.contains("duplicate bytes are excluded from sum_owners"));
        assert!(some.contains("no savings claimed"));
    }

    #[test]
    fn va_cross_check_marks_private_and_mapped_kinds() {
        let mut a = [[0u64; 3]; 10];
        a[0][1] = 1 << 20;
        a[2][1] = 5 << 20;
        let text = va_line(a);
        assert!(text.contains("0=1 MB P"));
        assert!(text.contains("2=5 MB M"));
        assert!(text.contains("P=private counted by OS"));
    }
}

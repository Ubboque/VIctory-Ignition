//! Opt-in allocation metadata. The ledger never holds a COM or guest-memory reference.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Graphics::Direct3D::ID3DDestructionNotifier;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

const CAPACITY: usize = 1 << 17;
const HEADER: &str = "schema_version,run_id,snapshot_id,phase,row_kind,guest_alloc_id,guest_generation,guest_resource_id,guest_addr_start,guest_addr_end,size_bytes,resource_id,backing_id,parent_backing_id,span_id,backing_offset_bytes,occupied_bytes,physical_alloc_bytes,byte_basis,subsystem,callsite_tag,source_path,source_line,host_backing_type,role,heap_type,cpu_page_property,memory_pool,owner_id,owner_kind,slot_generation,last_frame,last_draw,last_submit,queue_fences,residency_state,lifetime_state,cpu_leases,distinct_host_backings,survived_idle_drain,policy_charge_bytes,reason";
static CONFIG: OnceLock<Option<Config>> = OnceLock::new();
static TRACE: OnceLock<Trace> = OnceLock::new();

struct Config {
    folder: PathBuf,
    interval: Option<Duration>,
}

struct Trace {
    ledger: Mutex<Ledger>,
    deaths: Box<[AtomicU64]>,
    lost: AtomicU64,
    unavailable: AtomicU64,
    run: String,
}

#[derive(Clone, Copy, Default)]
struct Binding {
    start: u64,
    len: u64,
    frame: u64,
    draw: Option<u64>,
    generation: u64,
    guest_resource: Option<u64>,
}

#[derive(Clone, Copy)]
struct Record {
    id: u64,
    parent: Option<u64>,
    offset: u64,
    size: u64,
    basis: &'static str,
    kind: &'static str,
    role: &'static str,
    site: &'static Location<'static>,
    binding: Option<Binding>,
    heap: Option<[i32; 3]>,
    retire: Option<u64>,
    slot: Option<usize>,
    resident: bool,
    layout: Option<D3D12_RESOURCE_DESC>,
}

#[derive(Clone, Copy)]
struct View {
    id: u64,
    len: u64,
    section: u64,
    offset: u64,
}

#[derive(Default)]
struct Ledger {
    next: u64,
    objects: HashMap<usize, Record>,
    host_ids: HashMap<u64, Record>,
    sections: HashMap<usize, u64>,
    views: BTreeMap<u64, View>,
    owners: HashMap<(u64, u32), (u64, u64)>,
    free: Vec<usize>,
}

impl Ledger {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn generation(&self, start: u64) -> u64 {
        self.views
            .range(..=start)
            .next_back()
            .filter(|(at, view)| start - **at < view.len)
            .map(|(_, view)| {
                if view.section == 0 {
                    view.id
                } else {
                    view.section
                }
            })
            .unwrap_or(0)
    }

    fn forget(&mut self, start: u64, end: u64) {
        while let Some((&at, &view)) = self.views.range(..end).next_back() {
            let old_end = at + view.len;
            if old_end <= start {
                break;
            }
            self.views.remove(&at);
            if old_end > end {
                self.views.insert(
                    end,
                    View {
                        len: old_end - end,
                        offset: view.offset + end - at,
                        ..view
                    },
                );
            }
            if at < start {
                self.views.insert(
                    at,
                    View {
                        len: start - at,
                        ..view
                    },
                );
                break;
            }
        }
    }
}

pub(crate) fn enabled() -> bool {
    config().is_some()
}

fn config() -> Option<&'static Config> {
    CONFIG
        .get_or_init(|| {
            let folder = std::env::var_os("VICTORY_ADDRESS_DUMP_DIR")?;
            if folder.is_empty() {
                return None;
            }
            let interval = std::env::var("VICTORY_ADDRESS_DUMP_INTERVAL_MS")
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|&n| n != 0)
                .map(|n| Duration::from_millis(n.clamp(1000, 86_400_000)));
            Some(Config {
                folder: folder.into(),
                interval,
            })
        })
        .as_ref()
}

fn trace() -> Option<&'static Trace> {
    let config = config()?;
    let trace = TRACE.get_or_init(|| Trace {
        ledger: Mutex::new(Ledger {
            free: (0..CAPACITY).rev().collect(),
            ..Ledger::default()
        }),
        deaths: (0..CAPACITY).map(|_| AtomicU64::new(0)).collect(),
        lost: AtomicU64::new(0),
        unavailable: AtomicU64::new(0),
        run: format!("{}-{}", utc(), std::process::id()),
    });
    static START: OnceLock<()> = OnceLock::new();
    START.get_or_init(|| {
        if let Err(e) = std::thread::Builder::new()
            .name("victory-address-dump".into())
            .spawn(move || worker(trace, config))
        {
            tracing::warn!(error = %e, "memory address dump worker could not start");
        }
    });
    Some(trace)
}

fn utc() -> String {
    // SAFETY: Win32 fills the supplied SYSTEMTIME.
    let mut now = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTime(&mut now) };
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}.{:03}Z",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond, now.wMilliseconds
    )
}

unsafe extern "system" fn destroyed(data: *mut core::ffi::c_void) {
    let encoded = data as usize;
    if let Some(trace) = TRACE.get() {
        let slot = encoded & (CAPACITY - 1);
        let generation = (encoded / CAPACITY) as u64;
        let _ =
            trace.deaths[slot].compare_exchange(generation, 0, Ordering::AcqRel, Ordering::Relaxed);
    }
}

impl Trace {
    fn alive(&self, record: &Record) -> bool {
        record
            .slot
            .is_none_or(|slot| self.deaths[slot].load(Ordering::Acquire) == record.id)
    }

    fn reap(&self, ledger: &mut Ledger) {
        ledger.objects.retain(|_, r| {
            if self.alive(r) {
                true
            } else {
                ledger.free.extend(r.slot);
                false
            }
        });
    }
}

fn object(
    value: &impl Interface,
    heap: Option<[i32; 3]>,
    parent: Option<u64>,
    offset: u64,
    size: u64,
    kind: &'static str,
    basis: &'static str,
    site: &'static Location<'static>,
    layout: Option<D3D12_RESOURCE_DESC>,
) -> Option<u64> {
    let trace = trace()?;
    let key = value.as_raw() as usize;
    let mut ledger = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = ledger.objects.get(&key) {
        if trace.alive(old) {
            return Some(old.id);
        }
    }
    if let Some(old) = ledger.objects.remove(&key) {
        ledger.free.extend(old.slot);
    }
    if ledger.free.is_empty() {
        trace.reap(&mut ledger);
    }
    let Some(slot) = ledger.free.pop() else {
        trace.lost.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let id = ledger.id();
    let Ok(notifier) = value.cast::<ID3DDestructionNotifier>() else {
        ledger.free.push(slot);
        trace.unavailable.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let cookie = usize::try_from(id)
        .ok()
        .and_then(|id| id.checked_mul(CAPACITY));
    let Some(cookie) = cookie else {
        ledger.free.push(slot);
        trace.lost.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    trace.deaths[slot].store(id, Ordering::Release);
    // SAFETY: the callback cookie identifies a generation of a process-lifetime atomic slot.
    if unsafe { notifier.RegisterDestructionCallback(Some(destroyed), (cookie | slot) as *const _) }
        .is_err()
    {
        trace.deaths[slot].store(0, Ordering::Release);
        ledger.free.push(slot);
        trace.unavailable.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    ledger.objects.insert(
        key,
        Record {
            id,
            parent,
            offset,
            size,
            kind,
            basis,
            site,
            layout,
            heap,
            slot: Some(slot),
            role: "allocation",
            binding: None,
            retire: None,
            resident: false,
        },
    );
    Some(id)
}

fn properties(p: D3D12_HEAP_PROPERTIES) -> [i32; 3] {
    [p.Type.0, p.CPUPageProperty.0, p.MemoryPoolPreference.0]
}

fn kind(p: [i32; 3]) -> &'static str {
    match p[0] {
        1 => "d3d12_default",
        2 => "d3d12_upload",
        3 => "d3d12_readback",
        4 if p[1] == D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE.0 => "write_combined",
        4 => "shared_gpu",
        5 => "d3d12_gpu_upload",
        _ => "unknown",
    }
}

pub(crate) fn committed(
    device: &ID3D12Device,
    resource: &ID3D12Resource,
    site: &'static Location<'static>,
) {
    if !enabled() {
        return;
    }
    // SAFETY: the caller holds the live committed object and its device.
    let (desc, size, heap) = unsafe {
        let desc = resource.GetDesc();
        let info = device.GetResourceAllocationInfo(0, &[desc]);
        let mut heap = D3D12_HEAP_PROPERTIES::default();
        let got = resource.GetHeapProperties(Some(&mut heap), None).is_ok();
        (
            desc,
            (info.SizeInBytes != u64::MAX).then_some(info.SizeInBytes),
            got.then(|| properties(heap)),
        )
    };
    object(
        resource,
        heap,
        None,
        0,
        size.unwrap_or(0),
        heap.map_or("unknown", kind),
        if size.is_some() {
            "allocation_info"
        } else {
            "unknown"
        },
        site,
        Some(desc),
    );
}

#[track_caller]
pub(crate) fn placed(heap: &ID3D12Heap, resource: &ID3D12Resource, offset: u64, size: u64) {
    placement(heap, resource, offset, size, false);
}

#[track_caller]
pub(crate) fn imported(heap: &ID3D12Heap, resource: &ID3D12Resource, offset: u64, size: u64) {
    placement(heap, resource, offset, size, true);
}

#[track_caller]
fn placement(heap: &ID3D12Heap, resource: &ID3D12Resource, offset: u64, size: u64, imported: bool) {
    if !enabled() {
        return;
    }
    let site = Location::caller();
    // SAFETY: both handles are live at the successful placement site.
    let desc = unsafe { heap.GetDesc() };
    let p = properties(desc.Properties);
    let (size_of_backing, backing_type, basis) = if imported {
        // These pages already belong to the guest. The imported heap description
        // cannot establish incremental storage or identify all guest aliases.
        (0, "imported_heap", "unknown")
    } else {
        (desc.SizeInBytes, kind(p), "heap_desc")
    };
    let backing = object(
        heap,
        Some(p),
        None,
        0,
        size_of_backing,
        backing_type,
        basis,
        site,
        None,
    );
    if let Some(backing) = backing {
        object(
            resource,
            Some(p),
            Some(backing),
            offset,
            size,
            backing_type,
            "allocation_info",
            site,
            Some(unsafe { resource.GetDesc() }),
        );
    }
}

#[track_caller]
pub(crate) fn section(handle: usize, size: u64) {
    let Some(trace) = trace() else { return };
    let mut l = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    if l.host_ids.len() >= CAPACITY {
        trace.lost.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let id = l.id();
    if let Some(old) = l.sections.insert(handle, id) {
        l.host_ids.remove(&old);
    }
    l.host_ids.insert(
        id,
        Record {
            id,
            size,
            parent: None,
            offset: 0,
            basis: "logical_estimate",
            kind: "mapped_file",
            role: "guest_section",
            site: Location::caller(),
            binding: None,
            heap: None,
            retire: None,
            slot: None,
            resident: false,
            layout: None,
        },
    );
}

pub(crate) fn section_gone(handle: usize) {
    let Some(trace) = trace() else { return };
    let mut l = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(id) = l.sections.remove(&handle) {
        l.host_ids.remove(&id);
        l.views.retain(|_, v| v.section != id);
    }
}

pub(crate) fn view(at: usize, len: usize, section: Option<(usize, u64)>) {
    let Some(trace) = trace() else { return };
    let (start, len) = (at as u64, len as u64);
    let Some(end) = start.checked_add(len).filter(|_| len != 0) else {
        return;
    };
    let mut l = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    l.forget(start, end);
    if l.views.len() >= CAPACITY {
        trace.lost.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let (section, offset) = section
        .and_then(|(handle, offset)| Some((*l.sections.get(&handle)?, offset)))
        .unwrap_or_default();
    let id = l.id();
    l.views.insert(
        start,
        View {
            id,
            len,
            section,
            offset,
        },
    );
}

pub fn unmap(at: usize, len: usize) {
    let Some(trace) = TRACE.get() else { return };
    let mut l = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    if len == 0 {
        l.views.remove(&(at as u64));
    } else if let Some(end) = at.checked_add(len) {
        l.forget(at as u64, end as u64);
    }
}

pub(crate) fn bind(
    resource: &ID3D12Resource,
    start: u64,
    len: u64,
    guest_resource: Option<u64>,
    role: &'static str,
) {
    let Some(trace) = TRACE.get() else { return };
    if len == 0 || start.checked_add(len).is_none() {
        return;
    }
    let key = resource.as_raw() as usize;
    let mut l = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    if !l.objects.contains_key(&key) {
        return;
    }
    let generation = l.generation(start);
    if let Some(record) = l.objects.get_mut(&key) {
        record.role = role;
        record.binding = Some(Binding {
            start,
            len,
            generation,
            guest_resource,
            frame: crate::frame::current(),
            draw: None,
        });
    }
}

pub(crate) fn touch(resource: &ID3D12Resource) {
    let Some(trace) = TRACE.get() else { return };
    let Ok(mut l) = trace.ledger.try_lock() else {
        return;
    };
    if let Some(b) = l
        .objects
        .get_mut(&(resource.as_raw() as usize))
        .and_then(|r| r.binding.as_mut())
    {
        b.frame = crate::frame::current();
        b.draw = Some(crate::draw::drawn());
    }
}

pub(crate) fn retire(resource: &ID3D12Resource, target: u64) {
    let Some(trace) = TRACE.get() else { return };
    let mut l = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = l.objects.get_mut(&(resource.as_raw() as usize)) {
        r.retire = Some(target);
    }
}

pub(crate) fn descriptor(heap: u64, slot: u32, resource: Option<&ID3D12Resource>) {
    let Some(trace) = TRACE.get() else { return };
    let mut l = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    let key = (heap, slot);
    l.owners.remove(&key);
    if let Some(resource) = resource
        && let Some(r) = l.objects.get(&(resource.as_raw() as usize))
        && trace.alive(r)
    {
        if l.owners.len() >= CAPACITY {
            trace.lost.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let id = r.id;
        let generation = l.id();
        l.owners.insert(key, (generation, id));
    }
}

pub(crate) fn resident(resource: &impl Interface) {
    let Some(trace) = TRACE.get() else { return };
    if let Some(r) = trace
        .ledger
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .objects
        .get_mut(&(resource.as_raw() as usize))
    {
        r.resident = true;
    }
}

pub struct CpuAllocation(Option<u64>);

#[track_caller]
pub(crate) fn staging_slice(
    resource: &ID3D12Resource,
    offset: u64,
    bytes: u64,
    start: u64,
    len: u64,
) -> CpuAllocation {
    let Some(trace) = TRACE.get() else {
        return CpuAllocation(None);
    };
    if len == 0 || start.checked_add(len).is_none() {
        return CpuAllocation(None);
    }
    let mut l = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    let Some(parent) = l.objects.get(&(resource.as_raw() as usize)).copied() else {
        return CpuAllocation(None);
    };
    if l.host_ids.len() >= CAPACITY
        || offset
            .checked_add(bytes)
            .is_none_or(|end| end > parent.size)
    {
        trace.lost.fetch_add(1, Ordering::Relaxed);
        return CpuAllocation(None);
    }
    let id = l.id();
    let generation = l.generation(start);
    l.host_ids.insert(
        id,
        Record {
            id,
            parent: Some(parent.id),
            offset,
            size: bytes,
            site: Location::caller(),
            slot: None,
            role: "texture_staging",
            retire: None,
            binding: Some(Binding {
                start,
                len,
                generation,
                frame: crate::frame::current(),
                ..Binding::default()
            }),
            ..parent
        },
    );
    CpuAllocation(Some(id))
}

#[track_caller]
pub fn cpu_allocation(size: usize, guest: Option<(u64, u64)>, role: &'static str) -> CpuAllocation {
    let Some(trace) = trace() else {
        return CpuAllocation(None);
    };
    let mut l = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    if l.host_ids.len() >= CAPACITY {
        trace.lost.fetch_add(1, Ordering::Relaxed);
        return CpuAllocation(None);
    }
    let id = l.id();
    let binding = guest
        .filter(|(at, len)| *len != 0 && at.checked_add(*len).is_some())
        .map(|(start, len)| Binding {
            start,
            len,
            generation: l.generation(start),
            ..Binding::default()
        });
    l.host_ids.insert(
        id,
        Record {
            id,
            parent: None,
            offset: 0,
            size: size as u64,
            basis: "cpu_capacity",
            kind: "cpu_heap",
            role,
            site: Location::caller(),
            binding,
            heap: None,
            retire: None,
            slot: None,
            resident: false,
            layout: None,
        },
    );
    CpuAllocation(Some(id))
}

impl Drop for CpuAllocation {
    fn drop(&mut self) {
        if let (Some(id), Some(trace)) = (self.0, TRACE.get()) {
            trace
                .ledger
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .host_ids
                .remove(&id);
        }
    }
}
#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
struct RangeKey(u64, u64, u64);

#[derive(Default)]
struct RangeTotals {
    allocated: u64,
    inclusive: u64,
    backings: BTreeSet<u64>,
    spans: BTreeSet<(u64, u64, u64)>,
}

#[derive(Clone, Copy)]
struct Piece {
    range: RangeKey,
    low: u64,
    high: u64,
}

fn rank_ranges(records: &[Record]) -> (BTreeMap<RangeKey, RangeTotals>, bool) {
    let mut groups: BTreeMap<u64, Vec<&Record>> = BTreeMap::new();
    let capacities: HashMap<_, _> = records
        .iter()
        .filter(|r| r.parent.is_none())
        .map(|r| (r.id, r.size))
        .collect();
    for r in records {
        if let Some(b) = r.binding {
            groups.entry(b.generation).or_default().push(r);
        }
    }
    let mut ranges = BTreeMap::<_, RangeTotals>::new();
    let mut physical = BTreeMap::<u64, Vec<Piece>>::new();
    let mut remaining = 2 * CAPACITY;
    let mut truncated = false;
    'groups: for (generation, bindings) in groups {
        let boundaries = bindings
            .iter()
            .filter_map(|r| r.binding)
            .flat_map(|b| [b.start, b.start + b.len])
            .collect::<BTreeSet<_>>();
        for r in bindings {
            let Some(b) = r.binding else { continue };
            let backing = r.parent.unwrap_or(r.id);
            let Some(&capacity) = capacities.get(&backing) else {
                continue;
            };
            let mut low = b.start;
            for &high in boundaries.range((
                std::ops::Bound::Excluded(low),
                std::ops::Bound::Included(low + b.len),
            )) {
                let range = RangeKey(generation, low, high);
                let offset = low - b.start;
                // Only linear spans admit a byte-for-byte projection. An opaque texture
                // contributes its allocated extent if the full guest range is known.
                let opaque = matches!(
                    r.role,
                    "before_hash" | "texture_staging" | "texture_copy_back"
                ) || r
                    .layout
                    .is_some_and(|d| d.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER);
                let (p0, p1) = if opaque {
                    (r.offset, r.offset.saturating_add(r.size))
                } else {
                    (
                        r.offset.saturating_add(offset),
                        r.offset.saturating_add((high - b.start).min(r.size)),
                    )
                };
                let p1 = p1.min(capacity);
                if p0 < p1 {
                    if remaining == 0 {
                        truncated = true;
                        break 'groups;
                    }
                    remaining -= 1;
                    let out = ranges.entry(range).or_default();
                    out.backings.insert(backing);
                    out.spans.insert((backing, p0, p1));
                    physical.entry(backing).or_default().push(Piece {
                        range,
                        low: p0,
                        high: p1,
                    });
                }
                low = high;
            }
        }
    }
    for pieces in physical.values() {
        let mut events: BTreeMap<u64, Vec<(RangeKey, bool)>> = BTreeMap::new();
        for p in pieces {
            events.entry(p.low).or_default().push((p.range, true));
            events.entry(p.high).or_default().push((p.range, false));
        }
        let mut owners = BTreeMap::<RangeKey, usize>::new();
        let mut prev = 0;
        for (at, changes) in events {
            let len = at - prev;
            let count = owners.len() as u64;
            if count != 0 {
                for (i, key) in owners.keys().enumerate() {
                    let out = ranges.get_mut(key).expect("active range");
                    out.inclusive += len;
                    out.allocated += len / count + u64::from((i as u64) < len % count);
                }
            }
            for (key, add) in changes {
                if add {
                    *owners.entry(key).or_default() += 1;
                } else if let Some(n) = owners.get_mut(&key) {
                    *n -= 1;
                    if *n == 0 {
                        owners.remove(&key);
                    }
                }
            }
            prev = at;
        }
    }
    (ranges, truncated)
}

type Owners = Vec<((u64, u32), (u64, u64))>;

fn capture(trace: &Trace) -> (Vec<Record>, Vec<(u64, View)>, Owners, bool) {
    let mut l = trace.ledger.lock().unwrap_or_else(|e| e.into_inner());
    trace.reap(&mut l);
    let mut records: Vec<_> = l
        .objects
        .values()
        .chain(l.host_ids.values())
        .copied()
        .collect();
    let views: Vec<_> = l.views.iter().map(|(&at, &view)| (at, view)).collect();
    // Callbacks can run concurrently with copy-out. Flag a cut intersecting a destruction.
    let consistent = records.iter().all(|r| trace.alive(r));
    let mut owners: Owners = l
        .owners
        .iter()
        .map(|(&slot, &owner)| (slot, owner))
        .collect();
    drop(l);
    let sections: HashMap<_, _> = records
        .iter()
        .filter(|r| r.role == "guest_section")
        .map(|r| (r.id, *r))
        .collect();
    for &(start, v) in &views {
        if let Some(section) = sections.get(&v.section) {
            records.push(Record {
                id: v.id,
                parent: Some(v.section),
                offset: v.offset,
                size: v.len,
                role: "guest_view",
                binding: Some(Binding {
                    start,
                    len: v.len,
                    generation: v.section,
                    ..Binding::default()
                }),
                ..*section
            });
        }
    }
    records.sort_unstable_by_key(|r| r.id);
    owners.retain(|(_, (_, id))| records.binary_search_by_key(id, |r| r.id).is_ok());
    owners.sort_unstable();
    (records, views, owners, consistent)
}

fn csv(out: &mut impl Write, cells: &[String; 42]) -> io::Result<()> {
    for (i, cell) in cells.iter().enumerate() {
        if i != 0 {
            write!(out, ",")?;
        }
        if cell.contains([',', '"', '\r', '\n']) {
            write!(out, "\"{}\"", cell.replace('"', "\"\""))?;
        } else {
            write!(out, "{cell}")?;
        }
    }
    write!(out, "\r\n")
}

fn hex(n: u64) -> String {
    format!("{n:#x}")
}

fn field(n: Option<u64>) -> String {
    n.map(|v| v.to_string()).unwrap_or_default()
}

fn source_path(site: &Location<'_>) -> String {
    let path = site.file().replace('\\', "/");
    path.strip_prefix("./").unwrap_or(&path).to_owned()
}

fn row(trace: &Trace, snapshot: u64, phase: &str) -> [String; 42] {
    let mut cells = std::array::from_fn(|_| String::new());
    cells[0] = "1".into();
    cells[1] = trace.run.clone();
    cells[2] = snapshot.to_string();
    cells[3] = phase.into();
    cells
}

fn layout(desc: D3D12_RESOURCE_DESC) -> Value {
    json!({
        "dimension": desc.Dimension.0, "width": desc.Width, "height": desc.Height,
        "depth_or_array_size": desc.DepthOrArraySize, "mip_levels": desc.MipLevels,
        "format": desc.Format.0, "samples": desc.SampleDesc.Count, "flags": desc.Flags.0
    })
}

fn marker(folder: &Path, name: &str, run: &str) -> bool {
    let claimed = folder.join(format!(".{name}.{run}"));
    if fs::rename(folder.join(name), &claimed).is_err() {
        return false;
    }
    let _ = fs::remove_file(claimed);
    true
}

fn worker(trace: &'static Trace, config: &'static Config) {
    if let Err(error) = fs::create_dir_all(&config.folder) {
        tracing::warn!(%error, "memory address dump directory is unavailable");
    }
    let mut snapshot = 0;
    let mut skipped = 0;
    let mut next = config.interval.map(|d| Instant::now() + d);
    loop {
        let now = Instant::now();
        let drain = marker(&config.folder, "drain.request", &trace.run);
        let manual = marker(&config.folder, "snapshot.request", &trace.run);
        let periodic = next.is_some_and(|due| due <= now);
        if let (Some(due), Some(interval)) = (next, config.interval)
            && periodic
        {
            let elapsed = now.duration_since(due).as_millis() / interval.as_millis();
            skipped += elapsed as u64 + u64::from(drain || manual);
            next = Some(now + interval);
        }
        if drain || manual || periodic {
            snapshot += 1;
            let phase = if drain { "pre_drain" } else { "snapshot" };
            if let Err(e) = write_snapshot(
                trace,
                &config.folder,
                snapshot,
                phase,
                None,
                skipped,
                Value::Null,
            ) {
                tracing::warn!(error = %e, "memory address dump failed");
            }
            if drain {
                let pre = snapshot;
                snapshot += 1;
                let result = observe_drain();
                if let Err(e) = write_snapshot(
                    trace,
                    &config.folder,
                    snapshot,
                    "post_drain",
                    Some(pre),
                    skipped,
                    result,
                ) {
                    tracing::warn!(error = %e, "post-drain memory address dump failed");
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn observe_drain() -> Value {
    let (target, _) = crate::host::submissions();
    let start = Instant::now();
    loop {
        let (submitted, completed) = crate::host::submissions();
        let queued = crate::queue::queued();
        let fence = crate::host::address_dump_queue();
        let removed = fence.is_some_and(|(_, _, value)| value == u64::MAX);
        let aged_out = start.elapsed() >= Duration::from_secs(5);
        if (completed >= target && queued == 0) || aged_out || removed {
            return json!({
                "status": "partial",
                "timed_out": aged_out, "device_removed": removed,
                "elapsed_ms": start.elapsed().as_millis() as u64,
                "host_submission_target": target, "host_submission_started": submitted,
                "host_submission_finished": completed, "queued": queued,
                "direct_queue_fence": fence,
                "unverified_owners": ["concurrent recordings", "relay copy", "compact mip worker", "vendor presents", "CPU copy-back leases"]
            });
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn write_snapshot(
    trace: &Trace,
    folder: &Path,
    snapshot: u64,
    phase: &str,
    pre: Option<u64>,
    skipped: u64,
    drain: Value,
) -> io::Result<()> {
    let begin = Instant::now();
    let (records, views, owners, consistent) = capture(trace);
    let (ranges, truncated) = rank_ranges(&records);
    let totals_at = Instant::now();
    let stamp = utc();
    let suffix = format!("{stamp}_{}_{snapshot}", trace.run);
    fs::create_dir_all(folder)?;
    let csv_path = folder.join(format!("memory_dump_{suffix}.csv"));
    let json_path = folder.join(format!("memory_dump_summary_{suffix}.json"));
    let csv_tmp = csv_path.with_extension("csv.tmp");
    let json_tmp = json_path.with_extension("json.tmp");
    let paths = [&csv_tmp, &json_tmp];
    let save = (|| {
        let new = |p: &Path| OpenOptions::new().create_new(true).write(true).open(p);
        let mut rows = BufWriter::new(new(&csv_tmp)?);
        write!(rows, "{HEADER}\r\n")?;
        let mut bytes = 0u64;
        let mut pending = 0u64;
        let mut unknown_sizes = 0u64;
        let mut tags = BTreeMap::<_, (u64, u64)>::new();
        let mut layouts = BTreeMap::new();
        let finished = crate::host::submissions().1;
        let mut backing_pending = BTreeSet::new();
        for r in &records {
            if r.retire.is_some_and(|at| at > finished) {
                backing_pending.insert(r.parent.unwrap_or(r.id));
            }
        }
        let distinct: BTreeMap<_, _> = ranges
            .iter()
            .map(|(key, r)| (*key, r.backings.len()))
            .collect();
        for r in &records {
            let path = source_path(r.site);
            let tag = format!("{}:{}", path, r.site.line());
            let mut cells = row(trace, snapshot, phase);
            cells[4] = if r.parent.is_none() {
                "backing"
            } else {
                "binding"
            }
            .into();
            cells[11] = r.id.to_string();
            cells[12] = r.parent.unwrap_or(r.id).to_string();
            cells[13] = field(r.parent);
            if r.parent.is_some() {
                cells[14] = r.id.to_string();
                cells[15] = r.offset.to_string();
                cells[16] = r.size.to_string();
            } else {
                bytes += r.size;
                let t = tags.entry(tag.clone()).or_default();
                t.0 += r.size;
                t.1 += 1;
                if r.basis == "unknown" {
                    unknown_sizes += 1;
                } else {
                    cells[17] = r.size.to_string();
                }
                if backing_pending.contains(&r.id) {
                    pending += r.size;
                }
            }
            cells[18] = r.basis.into();
            cells[19] = if r.role == "allocation" {
                "unbound"
            } else {
                r.role
            }
            .into();
            cells[20] = tag;
            cells[21] = path;
            cells[22] = r.site.line().to_string();
            cells[23] = r.kind.into();
            cells[24] = r.role.into();
            if let Some([heap, page, pool]) = r.heap {
                cells[25] = heap.to_string();
                cells[26] = page.to_string();
                cells[27] = pool.to_string();
            }
            if let Some(b) = r.binding {
                if b.generation != 0 {
                    cells[5] = b.generation.to_string();
                    cells[6] = b.generation.to_string();
                }
                cells[7] = field(b.guest_resource);
                cells[8] = hex(b.start);
                cells[9] = hex(b.start + b.len);
                cells[10] = b.len.to_string();
                if b.frame != 0 {
                    cells[31] = b.frame.to_string();
                }
                cells[32] = field(b.draw);
                cells[38] = distinct
                    .range(
                        RangeKey(b.generation, b.start, 0)
                            ..RangeKey(b.generation, b.start + b.len, 0),
                    )
                    .map(|(_, &n)| n)
                    .max()
                    .map(|n| n.to_string())
                    .unwrap_or_default();
            }
            cells[33] = field(r.retire);
            cells[35] = if r.kind == "cpu_heap" || r.kind == "mapped_file" {
                "not_applicable"
            } else if r.resident {
                "resident"
            } else {
                "unknown"
            }
            .into();
            cells[36] = if r.retire.is_some_and(|at| at > finished) {
                "retired_pending_fence"
            } else {
                "live"
            }
            .into();
            if let Some(d) = r.layout {
                layouts.insert(r.id, layout(d));
            }
            if r.parent.is_none() && r.binding.is_some() {
                let mut backing = cells.clone();
                backing[5..11].iter_mut().for_each(String::clear);
                backing[31].clear();
                backing[32].clear();
                backing[38].clear();
                csv(&mut rows, &backing)?;
                cells[4] = "binding".into();
                cells[14] = r.id.to_string();
                cells[15] = r.offset.to_string();
                cells[16] = cells[17].clone();
                cells[17].clear();
            }
            csv(&mut rows, &cells)?;
        }
        for ((heap, slot), (generation, resource)) in owners {
            let mut cells = row(trace, snapshot, phase);
            cells[4] = "owner".into();
            cells[11] = resource.to_string();
            cells[19] = "descriptor".into();
            cells[28] = generation.to_string();
            cells[29] = "descriptor_slot".into();
            cells[30] = generation.to_string();
            cells[41] = format!("heap_id={heap},slot={slot}");
            csv(&mut rows, &cells)?;
        }
        for (at, view) in views.iter().filter(|(_, v)| v.section == 0) {
            let mut cells = row(trace, snapshot, phase);
            cells[4] = "reservation".into();
            cells[5] = view.id.to_string();
            cells[6] = view.id.to_string();
            cells[8] = hex(*at);
            cells[9] = hex(*at + view.len);
            cells[10] = view.len.to_string();
            cells[18] = "unknown".into();
            cells[19] = "guest_mapping".into();
            cells[41] = "backing_unobserved".into();
            csv(&mut rows, &cells)?;
        }
        rows.flush()?;
        rows.get_ref().sync_all()?;
        let attributed: u64 = ranges.values().map(|v| v.allocated).sum();
        let mut ranked: Vec<_> = ranges.iter().collect();
        ranked.sort_unstable_by_key(|(k, v)| (std::cmp::Reverse(v.allocated), k.1, k.0, k.2));
        let guest_rows: Vec<_> = ranked.into_iter().take(50).map(|(k, v)| json!({
            "guest_generation": k.0, "guest_addr_start": hex(k.1), "guest_addr_end": hex(k.2),
            "attributed_bytes": v.allocated, "inclusive_bytes": v.inclusive,
            "distinct_host_backings": v.backings.len(), "distinct_occupied_spans": v.spans.len(),
            "backing_ids": v.backings,
        })).collect();
        let mut sites: Vec<_> = tags.into_iter().collect();
        sites.sort_unstable_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));
        let sites: Vec<_> = sites
            .into_iter()
            .take(50)
            .map(|(tag, (size, count))| {
                json!({
                    "callsite_tag": tag, "allocated_bytes": size, "count": count
                })
            })
            .collect();
        let mem = crate::memtel::query_process_mem(None, 0);
        let policy = crate::shadow::address_dump_policy();
        let dxgi = crate::host::address_dump_video_memory().map(|groups| {
            groups
                .into_iter()
                .zip(["local", "non_local"])
                .map(|([budget, usage, available, reservation], segment)| {
                    json!({ "node": 0, "segment": segment, "budget": budget, "usage": usage,
                    "available_for_reservation": available, "current_reservation": reservation })
                })
                .collect::<Vec<_>>()
        });
        let report = json!({
            "schema_version": 1, "run_id": trace.run, "snapshot_id": snapshot, "utc": stamp,
            "phase": phase, "pre_snapshot_id": pre, "build": env!("CARGO_PKG_VERSION"),
            "adapter": crate::host::address_dump_adapter(), "dxgi": dxgi,
            "os": { "private_bytes": (mem.committed_bytes != 0).then_some(mem.committed_bytes),
                "working_set": (mem.working_set_bytes != 0).then_some(mem.working_set_bytes),
                "available_physical": crate::host::available_physical_ram(),
                "commit_headroom": crate::residency::headroom(), "page_faults": mem.page_faults },
            "drain": drain, "coverage": { "status": "partial", "consistent_cut": consistent,
                "guest_range_projection_truncated": truncated,
                "lost_records": trace.lost.load(Ordering::Relaxed),
                "unavailable_notifiers": trace.unavailable.load(Ordering::Relaxed),
                "unknown_size_count": unknown_sizes, "skipped_intervals": skipped,
                "snapshot_analysis_ms": totals_at.duration_since(begin).as_millis() as u64,
                "metadata_copy_bytes": records.capacity() * std::mem::size_of::<Record>(),
                "untracked": ["vendor/driver private allocations", "unhooked host objects", "complete queue and CPU leases"] },
            "totals": { "tracked_allocated_estimate_bytes": bytes, "attributed_bytes": attributed,
                "unattributed_padding_slack_and_anonymous_bytes": bytes.saturating_sub(attributed),
                "os_confirmed_per_allocation_commit_bytes": Value::Null },
            "top50_guest_ranges": guest_rows, "top50_callsites": sites,
            "retire_queues": { "tracked_pending_backing_bytes": pending, "host_finished": finished,
                "direct_queue_fence": crate::host::address_dump_queue() },
            "policy_counters": { "charged_card_buffer_bytes": policy[0],
                "materialized_hash_bytes_logical": policy[1], "charged_card_window_bytes": policy[2],
                "charged_mapped_window_bytes": policy[3] },
            "errors": [], "resource_layouts": layouts
        });
        let mut summary = BufWriter::new(new(&json_tmp)?);
        serde_json::to_writer_pretty(&mut summary, &report)?;
        summary.flush()?;
        summary.get_ref().sync_all()?;
        drop((rows, summary));
        fs::rename(&csv_tmp, &csv_path)?;
        if let Err(err) = fs::rename(&json_tmp, &json_path) {
            tracing::warn!(path = %csv_path.display(), "memory address dump orphan CSV");
            return Err(err);
        }
        tracing::info!(csv = %csv_path.display(), summary = %json_path.display(), bytes, attributed,
            "memory address dump written");
        Ok(())
    })();
    if save.is_err() {
        for path in paths {
            let _ = fs::remove_file(path);
        }
    }
    save
}
#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: u64, parent: Option<u64>, offset: u64, size: u64, start: Option<u64>) -> Record {
        Record {
            id,
            parent,
            offset,
            size,
            basis: "heap_desc",
            kind: "d3d12_default",
            role: "test",
            site: Location::caller(),
            heap: None,
            retire: None,
            slot: None,
            resident: false,
            layout: None,
            binding: start.map(|start| Binding {
                start,
                len: 65536,
                generation: 1,
                ..Binding::default()
            }),
        }
    }

    #[test]
    fn duplicate_backings_and_shared_heap_are_counted_once_per_physical_span() {
        let guest = 0x10000;
        let a = record(1, None, 0, 65536, Some(guest));
        let b = record(2, None, 0, 65536, Some(guest));
        let (r, _) = rank_ranges(&[a, b]);
        let total = &r[&RangeKey(1, guest, guest + 65536)];
        assert_eq!(
            (total.allocated, total.backings.len(), total.spans.len()),
            (131072, 2, 2)
        );
        let heap = record(10, None, 0, 64 << 20, None);
        let first = record(11, Some(10), 0, 65536, Some(guest));
        let mut second = record(12, Some(10), 0, 65536, Some(guest));
        assert_eq!(
            rank_ranges(&[heap, first, second])
                .0
                .values()
                .next()
                .unwrap()
                .allocated,
            65536
        );
        second.offset = 65536;
        let (r, _) = rank_ranges(&[heap, first, second]);
        let total = r.values().next().unwrap();
        assert_eq!(
            (total.allocated, total.backings.len(), total.spans.len()),
            (131072, 1, 2)
        );
    }

    #[test]
    fn alias_exposure_and_attributed_totals_differ() {
        let heap = record(10, None, 0, 65536, None);
        let a = record(11, Some(10), 0, 65536, Some(0x10000));
        let b = record(12, Some(10), 0, 65536, Some(0x30000));
        let (r, _) = rank_ranges(&[heap, a, b]);
        assert_eq!(r.values().map(|r| r.allocated).sum::<u64>(), 65536);
        assert!(
            r.values()
                .all(|r| r.inclusive == 65536 && r.allocated == 32768)
        );
    }

    #[test]
    fn partial_unmap_preserves_offsets_and_generation() {
        let mut ledger = Ledger::default();
        ledger.views.insert(
            0x10000,
            View {
                id: 1,
                len: 0x30000,
                section: 4,
                offset: 0x80000,
            },
        );
        ledger.forget(0x20000, 0x30000);
        assert_eq!(
            ledger.views.keys().copied().collect::<Vec<_>>(),
            [0x10000, 0x30000]
        );
        assert_eq!(ledger.views[&0x30000].offset, 0xa0000);
        assert_eq!(ledger.generation(0x30000), 4);
        assert_eq!(ledger.generation(0x20000), 0);
    }

    #[test]
    fn warp_writes_files_and_observes_backing_destruction() {
        let Some(config) = config() else { return };
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4,
        };
        // SAFETY: create a software device and two valid placed buffers.
        let (device, heap, a, b) = unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().unwrap();
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(
                &adapter,
                windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0,
                &mut device,
            )
            .unwrap();
            let device = device.unwrap();
            let mut heap: Option<ID3D12Heap> = None;
            device
                .CreateHeap(
                    &D3D12_HEAP_DESC {
                        SizeInBytes: 64 << 20,
                        Properties: D3D12_HEAP_PROPERTIES {
                            Type: D3D12_HEAP_TYPE_DEFAULT,
                            ..Default::default()
                        },
                        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                        ..Default::default()
                    },
                    &mut heap,
                )
                .unwrap();
            let heap = heap.unwrap();
            let buffer = |offset| {
                let mut resource: Option<ID3D12Resource> = None;
                device
                    .CreatePlacedResource(
                        &heap,
                        offset,
                        &D3D12_RESOURCE_DESC {
                            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                            Width: 65536,
                            Height: 1,
                            DepthOrArraySize: 1,
                            MipLevels: 1,
                            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                            ..Default::default()
                        },
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut resource,
                    )
                    .unwrap();
                resource.unwrap()
            };
            let a = buffer(0);
            let b = buffer(65536);
            (device, heap, a, b)
        };
        let trace = trace().unwrap();
        view(0x10000, 65536, None);
        placed(&heap, &a, 0, 65536);
        placed(&heap, &b, 65536, 65536);
        bind(&a, 0x10000, 65536, Some(1), "write_window");
        bind(&b, 0x10000, 65536, Some(1), "writable_twin");
        write_snapshot(trace, &config.folder, 1000, "test", None, 0, Value::Null).unwrap();
        let (before, _, _, _) = capture(trace);
        assert_eq!(before.iter().filter(|r| r.binding.is_some()).count(), 2);
        assert_eq!(
            rank_ranges(&before).0.values().next().unwrap().allocated,
            131072
        );
        fs::write(config.folder.join("snapshot.request"), []).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let prefix = format!("{}_1.json", trace.run);
            if fs::read_dir(&config.folder)
                .unwrap()
                .filter_map(Result::ok)
                .any(|entry| entry.file_name().to_string_lossy().ends_with(&prefix))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "snapshot marker did not produce a summary"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        drop((a, b, heap, device));
        let (after, _, _, _) = capture(trace);
        assert!(after.iter().all(|r| r.binding.is_none()));
        write_snapshot(
            trace,
            &config.folder,
            1001,
            "test",
            Some(1000),
            0,
            observe_drain(),
        )
        .unwrap();
    }
}

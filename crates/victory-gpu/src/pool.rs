//! Host memory for the textures the title fills, and for their staging
//! buffers, cut from blocks made once.
//!
//! Each such texture had an allocation of its own and its staging buffer
//! another. On an RX 7900 XTX an allocation takes about 310 microseconds
//! whatever its size, on one thread (`texture::allocation_costs`), and a
//! texture cut from a block 6: the pass that makes the textures shaders
//! pick by index (`draw.rs` `heap_textures`) got through 350-500 of the
//! 24,000 queued when the world loads in each of its 250 ms turns, some
//! forty seconds of a world without its textures.
//! `VICTORY_TEXTURE_POOL=0` makes every one an allocation of its own again.
//!
//! A piece given back is used again only two seconds later, and by then no
//! list names it (the owners' rule, as for allocations of their own): a
//! texture's piece comes back when the last reference to the host texture
//! goes (an object of ours the texture holds says so), a staging buffer's
//! when the last list that recorded its copy is reset. A host-copy buffer's
//! piece also waits for the submission the title may have put it in to
//! finish, so a dense-city pass that takes seconds cannot hand its bytes to
//! another buffer while the card still reads the first.
//!
//! An off-element buffer view used to make a host copy of its own, often
//! thousands of them in one dense-city frame. Where its parent copy was cut
//! from one of these blocks, the view is now another placed resource in that
//! same block: one backing allocation, several coherent views. The view keeps
//! the parent copy alive, and each piece still returns only on its own fence.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// Bytes of a block; pieces of more than half of one are not pooled (with
/// blocks made ahead, [`ahead`]: of more than one).
const BLOCK: u64 = 64 << 20;
/// Which pool an allocation census line counts (also the order of
/// [`POOL_MADE`]/[`POOL_RELEASED`]).
const KIND_TEXTURE: usize = 0;
const KIND_STAGING: usize = 1;
const KIND_SHARED: usize = 2;
const KIND_MAPPED: usize = 3;
const POOLS: usize = 4;
/// D3D12 blocks made and let go since the start, by [`KIND_`]. A block is one
/// `CreateHeap` (or one upload buffer) rather than the thousands of pieces cut
/// from it: the memory line reports these beside live occupancy.
static POOL_MADE: [AtomicU64; POOLS] = [const { AtomicU64::new(0) }; POOLS];
static POOL_RELEASED: [AtomicU64; POOLS] = [const { AtomicU64::new(0) }; POOLS];
/// Exact views cut from a block another host copy already made: count and
/// bytes, separate from block creations, so the saving can be measured.
static VIEW_CUT: AtomicU64 = AtomicU64::new(0);
static VIEW_BYTES: AtomicU64 = AtomicU64::new(0);
/// Blocks with nothing in them that are kept.
const SPARE: usize = 2;
/// The same while the card has room ([`room`]): 4 GiB of them.
const SPARE_KEPT: usize = 64;
/// The same of blocks of staging buffers, which are the PC's memory: run
/// crash-1 held 5.2 GB of them.
const STAGING_KEPT: usize = 8;
/// How many are kept now.
static SPARES: AtomicUsize = AtomicUsize::new(SPARE);

/// Sets how many empty blocks stay, by the card's memory (budget and use):
/// [`SPARE_KEPT`] below 85 % ([`crate::host::keep_freed`]), else [`SPARE`].
/// Asked once a second.
pub(crate) fn room(memory: Option<[u64; 4]>) {
    let pressure = crate::residency::pressured();
    let tight_ram = crate::residency::tight_host_ram();
    let limit = spares(memory, crate::host::keep_freed() && !pressure);
    SPARES.store(limit, Ordering::Relaxed);
    let tick = now();
    let critical = crate::residency::critical_commit();
    // A full pool can become idle while another subsystem needs the VRAM.
    // A busy allocator observes the new limit on its next allocation or tick.
    if let Ok(mut pool) = TEXTURES.try_lock() {
        pool.reclaim(tick, limit, true);
    }
    if let Ok(mut pool) = MAPPED.try_lock() {
        pool.reclaim(tick, limit, true);
    }
    if let Ok(mut pool) = STAGING.try_lock() {
        pool.reclaim(tick, staging_spare_limit(limit, pressure, critical, tight_ram), true);
    }
    if let Ok(mut pool) = SHARED.try_lock() {
        pool.reclaim(tick, staging_spare_limit(limit, pressure, critical, tight_ram), true);
    }
}

/// Cap idle host-RAM staging blocks (`D3D12_HEAP_TYPE_UPLOAD` in system RAM)
/// strictly on 16 GB PCs instead of reusing the VRAM block limit (`SPARE_KEPT`).
fn staging_spare_limit(limit: usize, pressure: bool, critical: bool, tight_ram: bool) -> usize {
    if critical {
        0
    } else if pressure {
        usize::from(!tight_ram)
    } else if tight_ram {
        limit.min(1)
    } else {
        limit.min(STAGING_KEPT)
    }
}

fn spares(memory: Option<[u64; 4]>, keep: bool) -> usize {
    match memory {
        Some([budget, used, ..]) if keep && u128::from(used) * 100 < u128::from(budget) * 85 => SPARE_KEPT,
        _ => SPARE,
    }
}

/// Milliseconds until a piece given back is used again. (It was three
/// frames, a tenth of a second while the title shows a loading screen at 30
/// a second, with up to 18 submissions in the air.)
const REST: u64 = 2500;

fn now() -> u64 {
    crate::host::now_ms()
}

pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_POOL").is_none_or(|v| v != "0"))
}

/// How many blocks of textures are made ahead, so that one has been there
/// for a while when its first piece is taken (`VICTORY_RIPE_BLOCKS`, 12;
/// 0: none, and new blocks are used at once, as before).
///
/// A page fault of lists already on the card, in a texture made the same
/// tenth of a second as the first piece of a block made for it, lost the
/// device in runs n08 and n11 (2026-11-25): the title gives a slot that
/// those lists read by index a new texture. Why the card does not have the
/// new block's addresses yet is not known (n11 waited for `MakeResident`;
/// `indirect::tests::new_blocks_under_readers` never loses it). A block that
/// every submission begun before its making has left behind ([`Ripe`]) has
/// no such lists: pieces are cut from those first.
fn ahead() -> usize {
    static AHEAD: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *AHEAD.get_or_init(|| std::env::var("VICTORY_RIPE_BLOCKS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(12))
}

/// Submissions begun and finished ([`crate::host::submissions`]), and how
/// many blocks to make ahead (0: every block is ripe at once).
#[derive(Clone, Copy)]
struct Ripe {
    started: u64,
    finished: u64,
    ahead: usize,
}

impl Ripe {
    const ALL: Ripe = Ripe { started: 0, finished: 0, ahead: 0 };

    fn now() -> Ripe {
        let (started, finished) = crate::host::submissions();
        // Not more than are kept ([`room`]): they would go and be made again.
        Ripe { started, finished, ahead: ahead().min(SPARES.load(Ordering::Relaxed)) }
    }

    fn is<B>(self, block: &Block<B>) -> bool {
        self.ahead == 0 || block.made <= self.finished
    }
}

/// Pieces cut from blocks that were not ripe, for want of a ripe one.
static UNRIPE: AtomicU64 = AtomicU64::new(0);

/// The free ranges of a block: start and length, never two that touch.
struct Ranges(BTreeMap<u64, u64>);

impl Ranges {
    fn new(size: u64) -> Ranges {
        Ranges(BTreeMap::from([(0, size)]))
    }

    /// The lowest place for `len` bytes at a multiple of `align`.
    fn take(&mut self, len: u64, align: u64) -> Option<u64> {
        let (start, size, at) = self.0.iter().find_map(|(&start, &size)| {
            let at = start.next_multiple_of(align);
            (at + len <= start + size).then_some((start, size, at))
        })?;
        self.0.remove(&start);
        if at > start {
            self.0.insert(start, at - start);
        }
        if at + len < start + size {
            self.0.insert(at + len, start + size - at - len);
        }
        Some(at)
    }

    fn give(&mut self, mut start: u64, mut len: u64) {
        if let Some((&before, &size)) = self.0.range(..start).next_back()
            && before + size == start
        {
            self.0.remove(&before);
            (start, len) = (before, len + size);
        }
        if let Some(size) = self.0.remove(&(start + len)) {
            len += size;
        }
        self.0.insert(start, len);
    }

    fn whole(&self, size: u64) -> bool {
        self.0.get(&0) == Some(&size)
    }
}

/// A part of a block.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Piece {
    block: usize,
    start: u64,
    len: u64,
}

/// The 64 MiB block behind a pooled host-copy buffer. An exact view of title
/// memory can be cut from the same block instead of making another one: the
/// bytes are separate placed resources, but there is one backing allocation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SharedBlock {
    block: usize,
}

struct Block<B> {
    memory: B,
    free: Ranges,
    /// The end of the highest piece ever taken: above it the memory is as
    /// it was made (zeros).
    used_to: u64,
    /// The newest submission begun when it was made ([`Ripe`]).
    made: u64,
    /// When that was (ms).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    since: u64,
}

struct Pool<B> {
    /// Where this pool's block creations and releases are counted.
    kind: usize,
    /// `None`: a block let go, its place to be used again.
    blocks: Vec<Option<Block<B>>>,
    /// Pieces given back, when each may be used again, and the submission
    /// they must wait for (`None` for pieces nothing on the card can name).
    resting: VecDeque<(u64, Option<u64>, Piece)>,
    /// The empty blocks it was last told to keep, and the most it keeps.
    spare: usize,
    most: usize,
    retry_growth_at: u64,
}

impl<B: Clone> Pool<B> {
    const fn new(most: usize, kind: usize) -> Pool<B> {
        Pool { kind, blocks: Vec::new(), resting: VecDeque::new(), spare: 0, most, retry_growth_at: 0 }
    }

    /// A piece of `len` bytes and the memory it lies in, and whether that
    /// part was ever used before; `make` makes a block when none has room.
    fn take(&mut self, len: u64, align: u64, now: u64, make: impl FnMut() -> Option<B>) -> Option<(Piece, B, bool)> {
        self.take_ripe(len, align, now, Ripe::ALL, true, make)
    }

    /// The same from a block that is ripe, if one has room; `make` makes one
    /// ahead too, when few are empty.
    fn take_ripe(
        &mut self,
        len: u64,
        align: u64,
        now: u64,
        ripe: Ripe,
        allow_growth: bool,
        mut make: impl FnMut() -> Option<B>,
    ) -> Option<(Piece, B, bool)> {
        // With blocks made ahead, what would be an allocation of its own (and
        // new when the card first reads it) lies in one of those too.
        if len == 0 || len > if ripe.ahead > 0 { BLOCK } else { BLOCK / 2 } {
            return None;
        }
        self.rested(now);
        let mut found = None;
        for (i, block) in self.blocks.iter_mut().enumerate() {
            if let Some(block) = block
                && ripe.is(block)
                && let Some(start) = block.free.take(len, align)
            {
                found = Some((i, start));
                break;
            }
        }
        if found.is_none() && ripe.ahead > 0 {
            // The one that has been there the longest.
            let mut unripe: Vec<(u64, usize)> =
                self.blocks.iter().enumerate().filter_map(|(i, b)| Some((b.as_ref()?.made, i))).collect();
            unripe.sort_unstable();
            found = unripe.into_iter().find_map(|(_, i)| Some((i, self.blocks[i].as_mut()?.free.take(len, align)?)));
        }
        // A failed 64 MiB block must not trigger another driver call for each
        // small texture. Existing free ranges remain usable during backoff.
        let (i, start) = match found {
            Some(found) => found,
            None if !allow_growth => return None,
            None => {
                let memory = self.grow(now, &mut make)?;
                let i = self.add(memory, ripe.started);
                (i, self.blocks[i].as_mut()?.free.take(len, align)?)
            }
        };
        if ripe.ahead > 0 {
            if !ripe.is(self.blocks[i].as_ref()?) {
                let n = UNRIPE.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    tracing::info!("textures cut from blocks made while lists ran that still run: {n}");
                }
            }
            let empty = self.blocks.iter().flatten().filter(|b| b.free.whole(BLOCK)).count();
            if allow_growth && empty < ripe.ahead
                && let Some(memory) = self.grow(now, &mut make)
            {
                self.add(memory, ripe.started);
            }
        }
        let block = self.blocks[i].as_mut()?;
        let again = start < block.used_to;
        block.used_to = block.used_to.max(start + len);
        Some((Piece { block: i, start, len }, block.memory.clone(), again))
    }

    fn grow(&mut self, now: u64, make: &mut impl FnMut() -> Option<B>) -> Option<B> {
        if now < self.retry_growth_at {
            return None;
        }
        let block = make();
        if block.is_some() {
            POOL_MADE[self.kind].fetch_add(1, Ordering::Relaxed);
        } else {
            self.retry_growth_at = now.saturating_add(500);
        }
        block
    }

    fn add(&mut self, memory: B, made: u64) -> usize {
        let i = match self.blocks.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                self.blocks.push(None);
                self.blocks.len() - 1
            }
        };
        self.blocks[i] = Some(Block { memory, free: Ranges::new(BLOCK), used_to: 0, made, since: crate::host::now_ms() });
        i
    }

    fn give(&mut self, piece: Piece, now: u64) {
        self.give_after(piece, now, None);
    }

    /// The same for a buffer a submission may name: its piece is not free
    /// until that submission has finished as well as the rest has passed.
    fn give_after(&mut self, piece: Piece, now: u64, submission: Option<u64>) {
        self.resting.push_back((now + REST, submission, piece));
    }

    /// Makes the pieces that rested long enough free, and lets go of empty
    /// blocks past [`SPARE`].
    fn rested(&mut self, now: u64) {
        self.reclaim(now, SPARES.load(Ordering::Relaxed), false);
    }

    fn reclaim(&mut self, now: u64, limit: usize, sweep: bool) {
        let mut any = false;
        let finished = crate::host::submissions().1;
        while let Some(&(ready, submission, piece)) = self.resting.front()
            && ready <= now
            && submission.is_none_or(|at| at <= finished)
        {
            self.resting.pop_front();
            if let Some(block) = self.blocks[piece.block].as_mut() {
                block.free.give(piece.start, piece.len);
                any |= block.free.whole(BLOCK);
            }
        }
        // (Without a piece given back too, once there is less room.)
        let most = limit.min(self.most);
        let previous = std::mem::replace(&mut self.spare, most);
        if sweep || any || most < previous {
            let mut spare = 0;
            for block in &mut self.blocks {
                if block.as_ref().is_some_and(|b| b.free.whole(BLOCK)) {
                    spare += 1;
                    if spare > most {
                        *block = None;
                        POOL_RELEASED[self.kind].fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }

    fn blocks(&self) -> usize {
        self.blocks.iter().flatten().count()
    }

    /// Bytes of the blocks not in free ranges: held by live pieces or resting
    /// after their owners let go, and so not yet safe to hand to another.
    fn occupied(&self) -> u64 {
        self.blocks
            .iter()
            .flatten()
            .map(|b| BLOCK - b.free.0.values().sum::<u64>())
            .sum()
    }
}

impl<B> Pool<B> {
    /// A read-only committed-versus-used snapshot, for an occasional
    /// diagnostics log. `spare_limit` is the limit [`Pool::reclaim`] would use
    /// for this pool now: a sweep under pressure lets go whole free blocks
    /// past it, which is counted as eligible without doing it. The fence and
    /// delay test is the one `reclaim` uses; nothing here waits, mutates the
    /// pool, or releases a piece.
    fn audit(&self, tick: u64, finished: u64, spare_limit: usize) -> [u64; 7] {
        let (mut allocated, mut occupied, mut free, mut touched, mut whole) = (0u64, 0u64, 0u64, 0u64, 0usize);
        for block in self.blocks.iter().flatten() {
            let open: u64 = block.free.0.values().sum();
            allocated += BLOCK;
            // The complement of the free ranges includes pieces still
            // resting in this block; their bytes are not reusable yet.
            occupied += BLOCK - open;
            free += open;
            touched += block.used_to;
            whole += usize::from(block.free.whole(BLOCK));
        }
        let (mut resting, mut eligible, mut oldest) = (0u64, 0u64, 0u64);
        for &(ready, submission, piece) in &self.resting {
            resting += piece.len;
            oldest = oldest.max(tick.saturating_sub(ready.saturating_sub(REST)));
            if ready <= tick && submission.is_none_or(|at| at <= finished) {
                eligible += piece.len;
            }
        }
        eligible += whole.saturating_sub(spare_limit.min(self.most)) as u64 * BLOCK;
        [allocated, occupied, free, touched, resting, eligible, oldest]
    }
}

/// A mapped upload buffer's memory.
#[derive(Clone)]
struct Upload(ID3D12Resource, *mut u8);
// SAFETY: the mapping is written by the owners of its pieces, each its own.
unsafe impl Send for Upload {}

static TEXTURES: Mutex<Pool<ID3D12Heap>> = Mutex::new(Pool::new(SPARE_KEPT, KIND_TEXTURE));
static STAGING: Mutex<Pool<Upload>> = Mutex::new(Pool::new(STAGING_KEPT, KIND_STAGING));
/// Host copies of title buffers, and mapped windows of title memory. Each was
/// a committed buffer of its own: the first dense-city buffer-view pass made
/// thousands of them and took seconds. They now share blocks, with the same
/// owner rule as textures: the piece comes back when the last reference to
/// the buffer goes, then rests before reuse.
static SHARED: Mutex<Pool<ID3D12Heap>> = Mutex::new(Pool::new(STAGING_KEPT, KIND_SHARED));
static MAPPED: Mutex<Pool<ID3D12Heap>> = Mutex::new(Pool::new(STAGING_KEPT, KIND_MAPPED));

const POOL_TEXTURE: u8 = 0;
const POOL_SHARED: u8 = 1;
const POOL_MAPPED: u8 = 2;

fn lock<T>(m: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Bytes of the pieces textures hold now.
static HELD: AtomicU64 = AtomicU64::new(0);

/// Bytes of the texture blocks no texture holds: the card's memory in use
/// by us that new textures take first.
pub(crate) fn texture_room() -> u64 {
    (lock(&TEXTURES).blocks() as u64 * BLOCK).saturating_sub(HELD.load(Ordering::Relaxed))
}

/// For the memory line: blocks of textures and of staging buffers, in MiB.
pub(crate) fn memory() -> [u64; 2] {
    [lock(&TEXTURES).blocks() as u64 * (BLOCK >> 20), lock(&STAGING).blocks() as u64 * (BLOCK >> 20)]
}

/// For the memory line: [allocated, occupied] MiB of host-copy blocks in PC
/// memory, then the same of mapped windows in the card's memory. Occupied
/// bytes are live pieces plus pieces still resting after their resource went;
/// the difference from allocated is free range a new copy can take at once.
pub(crate) fn buffer_memory() -> [u64; 4] {
    let shared = lock(&SHARED);
    let mapped = lock(&MAPPED);
    let mb = |bytes| bytes >> 20;
    [
        mb(shared.blocks() as u64 * BLOCK),
        mb(shared.occupied()),
        mb(mapped.blocks() as u64 * BLOCK),
        mb(mapped.occupied()),
    ]
}

/// Conservative committed-versus-used audit of the four pools, for an
/// occasional diagnostics log: [textures, staging, host copies, mapped
/// windows], each [allocated, occupied, free, touched, resting, eligible,
/// oldest idle ms]. Fields 0..6 are bytes, field 6 milliseconds. `touched`
/// is the `used_to` high-water; it overlaps `occupied` rather than adding to
/// it. A pool whose lock is busy reads as all zeros: diagnostics never waits
/// on an allocation or a frame.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) fn audit_blocks() -> [[u64; 7]; 4] {
    let tick = now();
    let (_, finished) = crate::host::submissions();
    let limit = SPARES.load(Ordering::Relaxed);
    let pressure = crate::residency::pressured();
    let critical = crate::residency::critical_commit();
    let tight_ram = crate::residency::tight_host_ram();
    let host_limit = staging_spare_limit(limit, pressure, critical, tight_ram);
    let mut out = [[0; 7]; 4];
    if let Some(pool) = TEXTURES.try_lock().ok() {
        out[KIND_TEXTURE] = pool.audit(tick, finished, limit);
    }
    if let Some(pool) = STAGING.try_lock().ok() {
        out[KIND_STAGING] = pool.audit(tick, finished, host_limit);
    }
    if let Some(pool) = SHARED.try_lock().ok() {
        out[KIND_SHARED] = pool.audit(tick, finished, host_limit);
    }
    if let Some(pool) = MAPPED.try_lock().ok() {
        out[KIND_MAPPED] = pool.audit(tick, finished, limit);
    }
    out
}

/// Blocks made and released since the start, in [`KIND_`] order: each pair is
/// one D3D12 block allocation and one let go under memory pressure. Unlike
/// `memtel`'s per-buffer counters, this is the underlying allocation count the
/// pools were added to reduce.
#[cfg(feature = "diagnostics")]
pub(crate) fn allocation_census() -> [u64; POOLS * 2] {
    let mut out = [0; POOLS * 2];
    for (i, (made, released)) in POOL_MADE.iter().zip(&POOL_RELEASED).enumerate() {
        out[2 * i] = made.load(Ordering::Relaxed);
        out[2 * i + 1] = released.load(Ordering::Relaxed);
    }
    out
}

/// Part of a block of mapped upload memory, back in the pool when dropped.
pub(crate) struct StagingPiece(Piece);

impl Drop for StagingPiece {
    fn drop(&mut self) {
        lock(&STAGING).give(self.0, now());
    }
}

/// `bytes` of upload memory, all zeros: the buffer it lies in, where in
/// that buffer, and its mapping. `None`: not pooled.
pub(crate) fn staging(host: &crate::host::Host, bytes: u64) -> Option<(StagingPiece, ID3D12Resource, u64, *mut u8)> {
    if !on() {
        return None;
    }
    // Copies from a buffer begin at multiples of 512.
    let bytes = bytes.next_multiple_of(512);
    // Required uploads and reuse of existing slices can proceed under pressure.
    let speculative = crate::texture::PICKING.get().is_some() && !crate::texture::BAKING.get();
    let allow_growth = !speculative || crate::residency::allow_speculative_staging_allocation();
    let (piece, memory, again) = lock(&STAGING).take_ripe(bytes, 512, now(), Ripe::ALL, allow_growth, || {
        let (buffer, data) = host.upload_buffer(BLOCK)?;
        crate::host::name(&buffer, || "staging of textures (a block)".into());
        Some(Upload(buffer, data))
    })?;
    let owned = StagingPiece(piece);
    // SAFETY: the piece lies in the block's mapping.
    let data = unsafe { memory.1.add(piece.start as usize) };
    if again {
        // What is not detiled into it (an unmapped texture) uploads zeros,
        // as from a buffer of its own.
        // SAFETY: the piece is ours alone.
        unsafe { std::ptr::write_bytes(data, 0, bytes as usize) };
    }
    Some((owned, memory.0, piece.start, data))
}

/// A host copy of title memory (`SHARED`) cut from a block instead of made
/// with a committed allocation of its own.
pub(crate) fn shared(
    host: &crate::host::Host,
    bytes: u64,
    site: &'static std::panic::Location<'static>,
) -> Option<(ID3D12Resource, *mut u8, Option<SharedBlock>)> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_CUSTOM,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
        MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
        ..Default::default()
    };
    host_buffer(
        host,
        bytes,
        heap,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        crate::memtel::SHARED,
        POOL_SHARED,
        &SHARED,
        site,
    )
}

/// The 64 MiB block behind `resource`, when it is a pooled host copy. An
/// exact view of title memory can be cut from that same block instead of
/// making another one.
pub(crate) fn shared_block(resource: &ID3D12Resource) -> Option<SharedBlock> {
    const KEY: GUID = GUID::from_u128(0x6f0e2f0c_5a59_4b1e_9a3f_7f4d2c9be713);
    // `SetPrivateDataInterface` stores an `IUnknown` pointer, and
    // `GetPrivateData` gives that pointer back with one extra reference. The
    // object is our `Reclaim`, which names the piece and pool it returns.
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut size = std::mem::size_of::<*mut c_void>() as u32;
    // SAFETY: a pointer-sized buffer for the interface pointer private data.
    unsafe {
        resource.GetPrivateData(&KEY, &mut size, Some(std::ptr::addr_of_mut!(ptr).cast())).ok()?;
    }
    if size < std::mem::size_of::<*mut c_void>() as u32 || ptr.is_null() {
        return None;
    }
    // SAFETY: `GetPrivateData` added a reference to an interface of ours.
    let held = unsafe { IUnknown::from_raw(ptr.cast()) };
    // SAFETY: the private data is our `Reclaim`, alive while `held` is.
    let (piece, pool) = unsafe {
        let reclaim = &*ptr.cast::<Reclaim>();
        (reclaim.piece, reclaim.pool)
    };
    drop(held);
    (pool == POOL_SHARED && lock(&SHARED).blocks.get(piece.block).is_some()).then_some(SharedBlock { block: piece.block })
}

/// An exact view's host copy cut from the block named by `backing`, not from
/// a new allocation. The view's bytes start at its own placed resource, so
/// descriptor `FirstElement` can stay zero as before; only the backing heap is
/// shared. Pieces still wait for the submitting submission before reuse.
#[track_caller]
pub(crate) fn shared_in(
    host: &crate::host::Host,
    backing: SharedBlock,
    bytes: u64,
    site: &'static std::panic::Location<'static>,
) -> Option<(ID3D12Resource, *mut u8)> {
    if !on() || bytes == 0 || bytes > BLOCK / 2 {
        return None;
    }
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    // SAFETY: the buffer description just made.
    let info = unsafe { host.device.GetResourceAllocationInfo(0, &[desc]) };
    if info.SizeInBytes == u64::MAX || info.SizeInBytes > BLOCK / 2 {
        return None;
    }
    let (piece, heap, again) = {
        let mut pool = lock(&SHARED);
        let block = pool.blocks.get_mut(backing.block)?.as_mut()?;
        let start = block.free.take(info.SizeInBytes, info.Alignment.max(1))?;
        let again = start < block.used_to;
        block.used_to = block.used_to.max(start + info.SizeInBytes);
        (Piece { block: backing.block, start, len: info.SizeInBytes }, block.memory.clone(), again)
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: the piece is no one else's; the block lives while its owner lives.
    let result = unsafe {
        host.device.CreatePlacedResource(
            &heap,
            piece.start,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut buffer,
        )
    };
    let buffer = match (result, buffer) {
        (Ok(()), Some(buffer)) => buffer,
        _ => {
            lock(&SHARED).give(piece, now());
            return None;
        }
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: a live, mapped, CPU-visible resource.
    if let Err(e) = unsafe { buffer.Map(0, None, Some(&mut data)) } {
        tracing::warn!(error = %e, "no mapping of an exact view cut from a block");
        lock(&SHARED).give(piece, now());
        return None;
    }
    if again {
        // SAFETY: the piece is ours alone until its fence-complete return.
        unsafe { std::ptr::write_bytes(data, 0, info.SizeInBytes as usize) };
    }
    crate::memtel::track(&buffer, crate::memtel::SHARED, bytes, site);
    #[cfg(feature = "diagnostics")]
    crate::memory_dump::placed(&heap, &buffer, piece.start, piece.len);
    give_buffer_back_with(&buffer, piece, POOL_SHARED);
    VIEW_CUT.fetch_add(1, Ordering::Relaxed);
    VIEW_BYTES.fetch_add(bytes, Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    crate::book::made(&buffer, || "an exact title view cut from a block".into());
    Some((buffer, data.cast()))
}

/// Exact views cut from an existing host-copy block: count and bytes.
pub(crate) fn view_cuts() -> [u64; 2] {
    [VIEW_CUT.load(Ordering::Relaxed), VIEW_BYTES.load(Ordering::Relaxed)]
}

/// A mapped window of title memory in the card's memory (`GPU_UPLOAD`) cut
/// from a block instead of made with a committed allocation of its own.
pub(crate) fn mapped(host: &crate::host::Host, bytes: u64, written: bool, site: &'static std::panic::Location<'static>) -> Option<(ID3D12Resource, *mut u8)> {
    if !host.mapped_card_memory() {
        return None;
    }
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_GPU_UPLOAD,
        ..Default::default()
    };
    let flags = if written { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE };
    let (buffer, data, _) = host_buffer(
        host,
        bytes,
        heap,
        flags,
        crate::memtel::GPU_UPLOAD,
        POOL_MAPPED,
        &MAPPED,
        site,
    )?;
    Some((buffer, data))
}

fn host_buffer(
    host: &crate::host::Host,
    bytes: u64,
    properties: D3D12_HEAP_PROPERTIES,
    resource_flags: D3D12_RESOURCE_FLAGS,
    memtel_kind: usize,
    pool_kind: u8,
    pool: &'static Mutex<Pool<ID3D12Heap>>,
    site: &'static std::panic::Location<'static>,
) -> Option<(ID3D12Resource, *mut u8, Option<SharedBlock>)> {
    if !on() || bytes == 0 || bytes > BLOCK / 2 {
        return None;
    }
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: resource_flags,
        ..Default::default()
    };
    // SAFETY: the buffer description just made.
    let info = unsafe { host.device.GetResourceAllocationInfo(0, &[desc]) };
    if info.SizeInBytes == u64::MAX || info.SizeInBytes > BLOCK / 2 {
        return None;
    }
    let (piece, block, again) = lock(pool).take(info.SizeInBytes, info.Alignment.max(1), now(), || {
        let heap_desc = D3D12_HEAP_DESC {
            SizeInBytes: BLOCK,
            Properties: properties,
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        if let Err(e) = unsafe { host.device.CreateHeap(&heap_desc, &mut heap) } {
            crate::residency::allocation_error(&e);
            tracing::warn!(error = %e, "no block of title-memory buffer copies");
            return None;
        }
        if let Some(h) = &heap {
            // Mapped card windows are read by shaders now; the other host-copy
            // blocks are rewritten and retired as views come and go.
            let class = if pool_kind == POOL_MAPPED {
                crate::host::ResidencyClass::Critical
            } else {
                crate::host::ResidencyClass::Transient
            };
            crate::host::priority(&host.device, h, class);
            if crate::host::strict_resident() {
                if let Err(e) = crate::host::resident(&host.device, h).and_then(|()| crate::host::mapped(&host.device)) {
                    tracing::warn!(error = %e, "a block of title-memory buffer copies is not resident");
                    return None;
                }
            } else {
                crate::host::mark_unmapped();
            }
        }
        heap
    })?;
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: the piece is no one else's; the block lives while it is taken.
    let result = unsafe {
        host.device.CreatePlacedResource(
            &block,
            piece.start,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut buffer,
        )
    };
    let buffer = match (result, buffer) {
        (Ok(()), Some(buffer)) => buffer,
        _ => {
            lock(pool).give(piece, now());
            return None;
        }
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: a live, mapped, CPU-visible resource.
    if let Err(e) = unsafe { buffer.Map(0, None, Some(&mut data)) } {
        tracing::warn!(error = %e, "no mapping of a pooled title-memory buffer");
        lock(pool).give(piece, now());
        return None;
    }
    if again {
        // Stale bytes from the last owner are never read by a new one: a
        // refresh writes what shaders need. Zeroing is cheap beside the
        // allocation it saves and keeps short-lived views safe.
        // SAFETY: the piece is ours alone.
        unsafe { std::ptr::write_bytes(data, 0, info.SizeInBytes as usize) };
    }
    crate::memtel::track(&buffer, memtel_kind, bytes, site);
    #[cfg(feature = "diagnostics")]
    crate::memory_dump::placed(&block, &buffer, piece.start, piece.len);
    give_buffer_back_with(&buffer, piece, pool_kind);
    #[cfg(feature = "diagnostics")]
    crate::book::made(&buffer, || "a title-memory buffer cut from a block".into());
    let backing = (pool_kind == POOL_SHARED).then_some(SharedBlock { block: piece.block });
    Some((buffer, data.cast(), backing))
}

/// An object the host texture holds and releases when it goes: its piece
/// is free then.
#[repr(C)]
struct Reclaim {
    methods: &'static [*const (); 3],
    references: AtomicU32,
    piece: Piece,
    pool: u8,
}

struct Methods([*const (); 3]);
// SAFETY: function addresses only.
unsafe impl Sync for Methods {}

static RECLAIM: Methods = Methods([query as *const (), add_ref as *const (), release as *const ()]);

unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    const E_NOINTERFACE: HRESULT = HRESULT(0x8000_4002_u32 as i32);
    // SAFETY: COM's arguments.
    unsafe {
        if out.is_null() {
            return HRESULT(0x8000_4003_u32 as i32);
        }
        if iid.as_ref().is_some_and(|iid| *iid == IUnknown::IID) {
            add_ref(this);
            *out = this;
            return HRESULT(0);
        }
        *out = std::ptr::null_mut();
    }
    E_NOINTERFACE
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    // SAFETY: one of ours, alive while a reference to it is.
    unsafe { (*this.cast::<Reclaim>()).references.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    // SAFETY: as above; the last reference frees the box it was made as.
    unsafe {
        let left = (*this.cast::<Reclaim>()).references.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            let gone = Box::from_raw(this.cast::<Reclaim>());
            match gone.pool {
                POOL_TEXTURE => {
                    HELD.fetch_sub(gone.piece.len, Ordering::Relaxed);
                    lock(&TEXTURES).give(gone.piece, now());
                }
                // A command list may still name this buffer when the title
                // drops it: wait for the submission it could be in, not just
                // for the clock, before another owner gets the same bytes.
                POOL_SHARED => lock(&SHARED).give_after(gone.piece, now(), Some(crate::host::retirement_target())),
                POOL_MAPPED => lock(&MAPPED).give_after(gone.piece, now(), Some(crate::host::retirement_target())),
                _ => {}
            }
        }
        left
    }
}

/// Whether textures of 64 KiB and less are placed at multiples of 4 KiB in
/// their block, where the host allows it (as before; `VICTORY_POOL_SMALL=0`:
/// at multiples of 64 KiB, as every other texture).
///
/// Ported from Belobug/VIctory-Belobug-AMD c278f0d, where 64 KiB multiples
/// are the default: the two device losses of the night of 2026-11-25 with
/// the pool in that fork's report (runs steps-ab2 and start-3) faulted in
/// the same kind of texture: 256x256, block-compressed, 7 levels, placed at
/// a 4 KiB multiple that is no 64 KiB one (offsets 0x406000 and 0x3fe6000 of
/// their blocks), never used before, read by the card the moment its slot
/// was made; the descriptor's base of both lies 0xa000 into the piece, on a
/// 64 KiB multiple, and its first level of 32 KiB from there ends 0x2000
/// past the piece. Why the card faulted there is not proven; textures at
/// 64 KiB multiples have none of that, for some memory (at most 60 KiB a
/// small texture).
fn small_placement() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_POOL_SMALL") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_POOL_SMALL").is_none_or(|v| v != "0"))
}

/// Diagnostics: whether the card reads a pooled texture inside the piece it
/// was placed in. A block's address is taken as the lowest of its textures'
/// descriptor bases less their pieces' starts (a texture's first level may
/// lie past its piece's start, never before it); a texture whose first level
/// the card would read from past its piece's end is said loudly. (Ported
/// from Belobug/VIctory-Belobug-AMD c278f0d.)
#[cfg(feature = "diagnostics")]
fn where_the_card_reads(heap: &ID3D12Heap, texture: &ID3D12Resource, piece: Piece) {
    static BLOCKS: Mutex<Vec<(usize, u64)>> = Mutex::new(Vec::new());
    static SAID: AtomicU64 = AtomicU64::new(0);
    let Some(base) = crate::book::address(texture) else { return };
    let Some(seen) = base.checked_sub(piece.start) else { return };
    let raw = heap.as_raw() as usize;
    let block = {
        let mut blocks = BLOCKS.lock().unwrap_or_else(|e| e.into_inner());
        match blocks.iter_mut().find(|b| b.0 == raw) {
            Some(b) => {
                b.1 = b.1.min(seen);
                b.1
            }
            None => {
                if blocks.len() >= 4096 {
                    blocks.remove(0);
                }
                blocks.push((raw, seen));
                seen
            }
        }
    };
    let into = base - block - piece.start;
    // SAFETY: a live texture.
    let desc = unsafe { texture.GetDesc() };
    // The first level's bytes, as a copy would have them.
    let mut level = 0u64;
    if let Some(host) = crate::host::made_host() {
        // SAFETY: plain query of a valid description.
        unsafe { host.device.GetCopyableFootprints(&desc, 0, 1, 0, None, None, None, Some(&raw mut level)) };
    }
    if into + level > piece.len {
        let n = SAID.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 50 || n.is_power_of_two() {
            tracing::error!(
                times = n,
                base = format_args!("{base:#x}"),
                piece_start = format_args!("{:#x}", piece.start),
                piece_len = format_args!("{:#x}", piece.len),
                into = format_args!("{into:#x}"),
                first_level_bytes = format_args!("{level:#x}"),
                width = desc.Width,
                height = desc.Height,
                levels = desc.MipLevels,
                format = desc.Format.0,
                "POOL: the card reads a pooled texture's first level past the end of the piece it was placed in"
            );
        }
    }
    // Every placement offset and where the first level lies, a few of them.
    static SHOWN: AtomicU64 = AtomicU64::new(0);
    if into > 0 && SHOWN.fetch_add(1, Ordering::Relaxed) < 40 {
        tracing::info!(
            into = format_args!("{into:#x}"),
            piece_start = format_args!("{:#x}", piece.start),
            piece_len = format_args!("{:#x}", piece.len),
            width = desc.Width,
            height = desc.Height,
            levels = desc.MipLevels,
            format = desc.Format.0,
            alignment = desc.Alignment,
            "pool: a texture's first level lies past its piece's start"
        );
    }
}

/// Textures made in the last second ([`fresh`]), and when.
static RECENT: Mutex<VecDeque<(usize, u64)>> = Mutex::new(VecDeque::new());

/// Whether `texture` was made in a block in the last second.
pub(crate) fn fresh(texture: &ID3D12Resource) -> bool {
    let raw = texture.as_raw() as usize;
    let since = now().saturating_sub(1000);
    RECENT.lock().unwrap_or_else(|e| e.into_inner()).iter().rev().take_while(|r| r.1 >= since).any(|r| r.0 == raw)
}

fn made_now(texture: &ID3D12Resource) {
    let now = now();
    let raw = texture.as_raw() as usize;
    {
        let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
        while recent.front().is_some_and(|r| r.1 + 1000 < now) {
            recent.pop_front();
        }
        recent.push_back((raw, now));
    }
    if !crate::descriptor::host::show_new_later() {
        return;
    }
    let begun = crate::host::submissions().0;
    NEWEST_BEGUN.fetch_max(begun, Ordering::Relaxed);
    let mut unseen = UNSEEN.lock().unwrap_or_else(|e| e.into_inner());
    let finished = crate::host::submissions().1;
    // Those every submission begun before them has left behind are no
    // one's concern any more (and a raw pointer may come again).
    unseen.retain(|_, b| *b > finished);
    unseen.insert(raw, begun);
}

/// Pooled textures made while submissions begun before them may still run:
/// the submissions begun when each was made (with
/// `crate::descriptor::host::show_new_later` only). Ported from
/// Belobug/VIctory-Belobug-AMD 4cd2d13.
static UNSEEN: std::sync::LazyLock<Mutex<std::collections::HashMap<usize, u64>>> = std::sync::LazyLock::new(Default::default);
/// The newest of those numbers (nothing to look up once it has finished).
static NEWEST_BEGUN: AtomicU64 = AtomicU64::new(0);

/// Whether a texture was made in a block while a submission begun before
/// it may still run ([`begun_before`]).
fn any_unseen() -> bool {
    NEWEST_BEGUN.load(Ordering::Relaxed) > crate::host::submissions().1
}

/// The submissions begun when `texture` was made in a block, if one of
/// those may still be on the card: lists already sent then must not find it
/// in a slot they read by index (`crate::descriptor::host::show_new_later`).
/// Every device loss with the pool in the report of
/// Belobug/VIctory-Belobug-AMD (runs n08, n11, n15, steps-ab2, start-3 and a
/// user's play-1125-2107) was a page fault at the first byte of a texture
/// made that very millisecond, its title slot changed "at once" while lists
/// sent before it read that slot by index.
pub(crate) fn begun_before(texture: &ID3D12Resource) -> Option<u64> {
    if !any_unseen() {
        return None;
    }
    let finished = crate::host::submissions().1;
    let raw = texture.as_raw() as usize;
    let unseen = UNSEEN.lock().unwrap_or_else(|e| e.into_inner());
    unseen.get(&raw).copied().filter(|&begun| begun > finished)
}

/// Makes `texture` give `piece` back when the last reference to it goes.
fn give_back_with(texture: &ID3D12Resource, piece: Piece) {
    give_back(texture, piece, POOL_TEXTURE);
}

/// The same for a host-copy buffer, from whichever block pool it was cut.
fn give_buffer_back_with(buffer: &ID3D12Resource, piece: Piece, pool: u8) {
    give_back(buffer, piece, pool);
}

fn give_back(resource: &ID3D12Resource, piece: Piece, pool: u8) {
    const KEY: GUID = GUID::from_u128(0x6f0e2f0c_5a59_4b1e_9a3f_7f4d2c9be713);
    let made = Box::into_raw(Box::new(Reclaim {
        methods: &RECLAIM.0,
        references: AtomicU32::new(1),
        piece,
        pool,
    }));
    // SAFETY: a COM object of ours with one reference, which this takes and
    // drops at the end; the resource takes its own.
    unsafe {
        let object = IUnknown::from_raw(made.cast());
        if resource.SetPrivateDataInterface(&KEY, &object).is_err() {
            // Never given back: the piece stays taken, nothing is reused
            // under a resource that may be alive.
            std::mem::forget(object);
        }
    }
}

/// A texture of `desc` (no target, depth or unordered access) in a block;
/// `None`: not pooled, or the host refused.
///
/// # Safety
/// `desc` is a valid description.
pub(crate) unsafe fn texture(
    device: &ID3D12Device,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    if !on() {
        return None;
    }
    // Small textures lie at multiples of 4 KiB where the host allows it
    // (the top mip is 64 KiB at most) and [`small_placement`] says so: 64 KiB
    // each otherwise.
    // SAFETY: the caller's description.
    let mut d = unsafe { *desc };
    d.Alignment = if small_placement() { u64::from(D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT) } else { 0 };
    // SAFETY: plain queries.
    let mut info = unsafe { device.GetResourceAllocationInfo(0, &[d]) };
    if info.SizeInBytes == u64::MAX || info.Alignment != d.Alignment {
        d.Alignment = 0;
        info = unsafe { device.GetResourceAllocationInfo(0, &[d]) };
    }
    if info.SizeInBytes == u64::MAX {
        return None;
    }
    #[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
    let (piece, heap, again) = lock(&TEXTURES).take_ripe(info.SizeInBytes, info.Alignment.max(1), now(), Ripe::now(), true, || {
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: BLOCK,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | crate::host::not_resident(),
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        if let Err(e) = unsafe { device.CreateHeap(&desc, &mut heap) } {
            crate::residency::allocation_error(&e);
            tracing::warn!(error = %e, "no block of texture memory");
        }
        if let Some(h) = &heap {
            // Long-lived shader-readable textures keep the driver's normal
            // priority: only owners and fences decide when their bytes go.
            crate::host::priority(device, h, crate::host::ResidencyClass::Active);
            if crate::host::strict_resident() {
                if let Err(e) = crate::host::resident(device, h).and_then(|()| crate::host::mapped(device)) {
                    tracing::warn!(error = %e, "a block of texture memory is not resident");
                    return None;
                }
            } else {
                crate::host::mark_unmapped();
            }
        }
        heap
    })?;
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: the piece is no one else's; the heap lives while a piece of
    // it is taken.
    let result = unsafe { device.CreatePlacedResource(&heap, piece.start, &d, state, None, &mut made) };
    match (result, made) {
        (Ok(()), Some(made)) => {
            HELD.fetch_add(piece.len, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::memory_dump::placed(&heap, &made, piece.start, piece.len);
            give_back_with(&made, piece);
            made_now(&made);
            #[cfg(feature = "diagnostics")]
            {
                crate::book::made(&made, || "a texture in a block".into());
                where_the_card_reads(&heap, &made, piece);
                crate::book::block(&heap, &made, piece.start, BLOCK);
                crate::book::note(made.as_raw() as usize, || {
                    let block = lock(&TEXTURES).blocks.get(piece.block).and_then(Option::as_ref).map(|b| (b.made, b.since));
                    let (submission, since) = block.unwrap_or_default();
                    format!(
                        "; piece {:#x}+{:#x} of block {} {:#x} made {:.1} s before it at submission {submission}, used before: {again}, made at submissions {:?}",
                        piece.start,
                        piece.len,
                        piece.block,
                        heap.as_raw() as usize,
                        now().saturating_sub(since) as f64 / 1e3,
                        crate::host::submissions()
                    )
                });
            }
            Some(made)
        }
        _ => {
            lock(&TEXTURES).give(piece, now());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_cut_aligned_and_join_again() {
        let mut r = Ranges::new(1024);
        assert_eq!(r.take(100, 64), Some(0));
        assert_eq!(r.take(100, 64), Some(128));
        assert_eq!(r.take(28, 4), Some(100));
        assert_eq!(r.take(2000, 4), None);
        r.give(128, 100);
        r.give(0, 100);
        assert!(!r.whole(1024));
        r.give(100, 28);
        assert!(r.whole(1024));
    }

    #[test]
    fn empty_blocks_stay_while_the_card_has_room() {
        assert_eq!(spares(Some([100, 84, 0, 0]), true), SPARE_KEPT);
        assert_eq!(spares(Some([100, 85, 0, 0]), true), SPARE);
        assert_eq!(spares(Some([100, 10, 0, 0]), false), SPARE);
        assert_eq!(spares(None, true), SPARE);
    }

    #[test]
    fn a_failed_block_is_not_retried_for_each_small_upload() {
        let mut pool: Pool<u32> = Pool::new(2, KIND_TEXTURE);
        let calls = std::cell::Cell::new(0);
        let refuse = || { calls.set(calls.get() + 1); None };
        for size in [704008, 179720, 179720, 24080, 48648, 524288, 89616, 351760] {
            assert!(pool.take(size, 512, 12, refuse).is_none());
        }
        assert_eq!(calls.get(), 1);
        assert!(pool.take(24080, 512, 1012, || Some(1)).is_some());
    }

    #[test]
    fn budget_tick_reclaims_idle_blocks_without_reusing_live_or_resting_pieces() {
        let mut pool = Pool::new(STAGING_KEPT, KIND_STAGING);
        let (held, _, _) = pool.take(BLOCK / 2, 1, 0, || Some(1)).unwrap();
        let (resting, _, _) = pool.take(BLOCK / 2, 1, 0, || Some(2)).unwrap();
        pool.give(resting, 0);
        for i in 0..12 {
            pool.add(i, 0);
        }
        pool.reclaim(0, SPARE_KEPT, true);
        assert_eq!(pool.blocks(), STAGING_KEPT + 1);
        pool.reclaim(REST - 1, SPARE, true);
        assert_eq!(pool.blocks(), SPARE + 1);
        assert_eq!(pool.resting.len(), 1);
        pool.reclaim(REST, 0, true);
        assert_eq!(pool.blocks(), 1);
        assert!(pool.resting.is_empty());
        pool.give(held, REST);
        pool.reclaim(2 * REST, 0, true);
        assert_eq!(pool.blocks(), 0);
    }

    #[test]
    fn denied_growth_reuses_free_pieces_without_starting_driver_backoff() {
        let mut pool = Pool::new(0, KIND_STAGING);
        let half = BLOCK / 2;
        let (first, _, _) = pool.take(half, 512, 0, || Some(1)).unwrap();
        let denied = || panic!("should not allocate a speculative block");
        let (second, reused, _) = pool.take_ripe(half, 512, 0, Ripe::ALL, false, denied).unwrap();
        assert_eq!(first.block, second.block);
        assert_eq!(reused, 1);
        assert!(pool.take_ripe(half, 512, 0, Ripe::ALL, false, denied).is_none());
        assert_eq!(pool.take(half, 512, 0, || Some(2)).unwrap().1, 2);
    }

    #[test]
    fn pieces_never_overlap_and_rest_before_they_are_used_again() {
        let mut pool: Pool<u32> = Pool::new(SPARE, KIND_TEXTURE);
        let made = std::cell::Cell::new(0);
        let make = || {
            made.set(made.get() + 1);
            Some(made.get())
        };
        let mut taken: Vec<Piece> = Vec::new();
        for i in 0..500u64 {
            let (p, _, again) = pool.take(65536 * (1 + i % 7), 65536, 0, make).unwrap();
            assert!(!again);
            assert!(taken.iter().all(|q| q.block != p.block || p.start + p.len <= q.start || q.start + q.len <= p.start));
            taken.push(p);
        }
        let blocks = pool.blocks();
        assert!(blocks >= 2);
        // Given back at 10: not used again before 10 + REST.
        let first = taken[0];
        pool.give(first, 10);
        let (p, _, _) = pool.take(first.len, 65536, 10 + REST - 1, make).unwrap();
        assert_ne!((p.block, p.start), (first.block, first.start));
        let (q, _, again) = pool.take(first.len, 65536, 10 + REST, make).unwrap();
        assert_eq!((q.block, q.start, again), (first.block, first.start, true));
        // Everything back: the empty blocks past the spare ones go.
        for p in taken.drain(1..).chain([p, q]) {
            pool.give(p, 20);
        }
        pool.rested(20 + REST);
        assert_eq!(pool.blocks(), blocks.min(SPARE));
        // Too big for a block, and a block that cannot be made.
        assert!(pool.take(BLOCK, 65536, 30, make).is_none());
        let mut none: Pool<u32> = Pool::new(SPARE, KIND_TEXTURE);
        assert!(none.take(65536, 65536, 0, || None).is_none());
    }

    #[test]
    fn pieces_come_from_blocks_older_than_the_lists_that_run() {
        let mut pool: Pool<u64> = Pool::new(SPARE_KEPT, KIND_TEXTURE);
        let made = std::cell::Cell::new(0);
        let make = || {
            made.set(made.get() + 1);
            Some(made.get())
        };
        let at = |started, finished| Ripe { started, finished, ahead: 2 };
        let take = |pool: &mut Pool<u64>, ripe| pool.take_ripe(BLOCK / 2, 65536, 0, ripe, true, make).unwrap().1;
        // Nothing runs: at once, and two are made ahead, one a time.
        assert_eq!(take(&mut pool, at(0, 0)), 1);
        assert_eq!(made.get(), 2);
        assert_eq!(take(&mut pool, at(0, 0)), 1);
        assert_eq!(made.get(), 3);
        // 4 is made while submission 5 runs.
        assert_eq!(take(&mut pool, at(5, 4)), 2);
        assert_eq!(made.get(), 4);
        assert_eq!(take(&mut pool, at(5, 4)), 2);
        assert_eq!(take(&mut pool, at(6, 4)), 3);
        assert_eq!(take(&mut pool, at(6, 4)), 3);
        // None is ripe: the oldest; it is ripe once 5 has finished.
        assert_eq!(take(&mut pool, at(7, 4)), 4);
        assert_eq!(take(&mut pool, at(7, 5)), 4);
        // A whole block's worth too.
        assert_eq!(pool.take_ripe(BLOCK, 65536, 0, at(8, 7), true, make).unwrap().1, 5);
        // Off: the first with room, whatever its age, none ahead.
        let n = made.get();
        assert_eq!(pool.take(BLOCK / 2, 65536, 0, make).unwrap().1, 6);
        assert_eq!(made.get(), n);
        assert!(pool.take(BLOCK, 65536, 0, make).is_none());
    }

    /// A pooled texture's piece comes back when its last reference goes, not
    /// before; its staging piece begins as zeros.
    #[test]
    fn a_texture_gives_its_piece_back_when_it_goes() {
        let Some(host) = crate::host::host() else { return };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        // SAFETY: a valid description.
        let Some(t) = (unsafe { texture(&host.device, &desc, D3D12_RESOURCE_STATE_COMMON) }) else { return };
        assert_eq!(crate::host::references(&t), 1, "what the texture holds is no reference to it");
        let resting = || lock(&TEXTURES).resting.len();
        let before = resting();
        let other = t.clone();
        drop(t);
        assert_eq!(resting(), before);
        drop(other);
        assert_eq!(resting(), before + 1);
        // SAFETY: the piece's mapping, 4096 bytes of it ours.
        unsafe {
            let (piece, _, at, data) = staging(host, 4096).unwrap();
            assert!(at.is_multiple_of(512));
            std::ptr::write_bytes(data, 0xAB, 4096);
            drop(piece);
            lock(&STAGING).rested(u64::MAX);
            let (_piece, _, _, data) = staging(host, 4096).unwrap();
            assert!((0..4096).all(|i| *data.add(i) == 0));
            // SAFETY: plain query.
            assert!(host.device.GetDeviceRemovedReason().is_ok());
        }
    }

    #[test]
    fn occupied_heaps_count_live_and_resting_but_not_free() {
        let mut pool: Pool<u32> = Pool::new(SPARE, KIND_TEXTURE);
        assert_eq!(pool.occupied(), 0);
        let (a, _, _) = pool.take(BLOCK / 4, 1, 0, || Some(1)).unwrap();
        assert_eq!(pool.occupied(), BLOCK / 4);
        let (b, _, _) = pool.take(BLOCK / 4, 1, 0, || Some(2)).unwrap();
        assert_eq!(pool.occupied(), BLOCK / 2);
        // Given back but not rested yet: still not free for another owner.
        pool.give(a, 0);
        assert_eq!(pool.occupied(), BLOCK / 2);
        pool.reclaim(REST, SPARE, true);
        assert_eq!(pool.occupied(), BLOCK / 4);
        pool.give(b, REST);
        pool.reclaim(2 * REST, 0, true);
        assert_eq!(pool.occupied(), 0);
    }

    /// Measurement only: a taken piece lowers free bytes and is occupied and
    /// touched; it is resting and eligible only after it is given back and
    /// the delay and fence allow it. No device is needed.
    #[test]
    fn audit_counts_a_piece_only_after_it_is_given_back() {
        let mut pool: Pool<u32> = Pool::new(SPARE, KIND_TEXTURE);
        pool.add(1, 0);
        let before = pool.audit(0, 0, SPARE);
        assert_eq!(before[0], BLOCK);
        assert_eq!(before[2], BLOCK);

        let len = BLOCK / 8;
        let (piece, _, _) = pool.take(len, 1, 0, || Some(2)).unwrap();
        let taken = pool.audit(0, 0, SPARE);
        assert!(taken[2] < before[2], "free bytes went down when the piece was taken");
        assert!(taken[0] >= taken[1] && taken[0] >= taken[3], "occupied and high-water stay inside allocated");
        assert_eq!(taken[1] + taken[2], taken[0]);
        assert_eq!(taken[3], len);
        assert_eq!((taken[4], taken[5], taken[6]), (0, 0, 0));

        pool.give(piece, 10);
        let resting = pool.audit(10, u64::MAX, SPARE);
        assert_eq!(resting[1], len, "a resting piece still occupies bytes");
        assert_eq!(resting[4], len);
        assert_eq!((resting[5], resting[6]), (0, 0), "not eligible before the rest");
        let nearly = pool.audit(10 + REST - 1, u64::MAX, SPARE);
        assert_eq!((nearly[5], nearly[6]), (0, REST - 1));
        let ready = pool.audit(10 + REST, 0, SPARE);
        assert_eq!((ready[5], ready[6]), (len, REST), "a piece with no fence is eligible on time");

        // The same piece, held for a submission that has not finished.
        let (piece, _, _) = pool.take(len, 1, 10 + REST, || Some(3)).unwrap();
        pool.give_after(piece, 10 + REST, Some(u64::MAX));
        let waiting = pool.audit(10 + 2 * REST, 0, SPARE);
        assert_eq!(waiting[5], 0, "an unfinished submission keeps it ineligible");
        let cleared = pool.audit(10 + 2 * REST, u64::MAX, SPARE);
        assert_eq!(cleared[5], len);

        // Whole empty blocks past the spare limit are eligible as capacity.
        pool.add(4, 0);
        pool.add(5, 0);
        pool.add(6, 0);
        let spare = pool.audit(10 + 2 * REST, u64::MAX, SPARE);
        assert_eq!(spare[5], len + BLOCK, "one whole block beyond the spare limit");
    }

    #[test]
    fn a_buffer_piece_waits_for_its_submission_as_well_as_the_rest() {
        let mut pool: Pool<u32> = Pool::new(SPARE, KIND_TEXTURE);
        let (piece, _, _) = pool.take(BLOCK / 4, 1, 0, || Some(1)).unwrap();
        pool.give_after(piece, 0, Some(u64::MAX));
        pool.reclaim(REST, SPARE, true);
        assert_eq!(pool.occupied(), BLOCK / 4, "the card may still read those bytes");
        assert_eq!(pool.resting.len(), 1);
        pool.resting.front_mut().unwrap().1 = Some(crate::host::submissions().1);
        pool.reclaim(REST, SPARE, true);
        assert_eq!(pool.occupied(), 0);
        assert!(pool.resting.is_empty());
    }

    /// The new host-copy pools must place live buffers in disjoint ranges,
    /// whether the buffer is in PC memory or in card memory the CPU maps.
    #[test]
    fn host_copies_from_blocks_have_disjoint_addresses() {
        let Some(host) = crate::host::host() else { return };
        if !on() {
            return;
        }
        let site = std::panic::Location::caller();
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        let mut held: Vec<ID3D12Resource> = Vec::new();
        for _ in 0..256 {
            let (buffer, data, _) = shared(host, 4096, site).expect("a host copy cut from a block");
            // SAFETY: a mapped piece of 4096 bytes, ours alone while held.
            unsafe { std::ptr::write_bytes(data, 0x5a, 4096) };
            // SAFETY: a live buffer.
            let at = unsafe { buffer.GetGPUVirtualAddress() };
            ranges.push((at, at + 4096));
            held.push(buffer);
        }
        if host.mapped_card_memory() {
            for _ in 0..64 {
                let (buffer, data) = mapped(host, 4096, true, site).expect("a mapped window cut from a block");
                // SAFETY: as above.
                unsafe { std::ptr::write_bytes(data, 0xa5, 4096) };
                // SAFETY: a live buffer.
                let at = unsafe { buffer.GetGPUVirtualAddress() };
                ranges.push((at, at + 4096));
                held.push(buffer);
            }
        }
        ranges.sort_unstable();
        for pair in ranges.windows(2) {
            assert!(pair[0].1 <= pair[1].0, "two live pooled buffers overlap");
        }
        // SAFETY: plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }

    /// Exact views cut from a host copy's block must not overlap it or each
    /// other. They are separate placed resources; the heap is what is shared.
    #[test]
    fn exact_views_cut_from_a_block_have_disjoint_addresses() {
        let Some(host) = crate::host::host() else { return };
        if !on() {
            return;
        }
        let site = std::panic::Location::caller();
        let (parent, _, _) = shared(host, 64 << 10, site).expect("a host copy cut from a block");
        let found = shared_block(&parent).expect("the host copy's block can be found from its resource");
        let before = view_cuts();
        let mut ranges = Vec::new();
        // SAFETY: a live buffer.
        let at = unsafe { parent.GetGPUVirtualAddress() };
        ranges.push((at, at + (64 << 10)));
        let mut held = vec![parent];
        for _ in 0..64 {
            let (buffer, data) = shared_in(host, found, 4096, site).expect("an exact view cut from the block");
            // SAFETY: a mapped piece of 4096 bytes, ours alone while held.
            unsafe { std::ptr::write_bytes(data, 0x5a, 4096) };
            // SAFETY: a live buffer.
            let at = unsafe { buffer.GetGPUVirtualAddress() };
            ranges.push((at, at + 4096));
            held.push(buffer);
        }
        ranges.sort_unstable();
        for pair in ranges.windows(2) {
            assert!(pair[0].1 <= pair[1].0, "an exact view overlaps a live host copy");
        }
        let after = view_cuts();
        assert!(after[0] >= before[0] + 64, "the views must be counted as cut from a block");
        // SAFETY: plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }

    /// An unusually large host copy must still get the committed buffer it
    /// had before pooling; only the small ones are cut from blocks.
    #[test]
    fn a_buffer_too_large_for_a_block_keeps_the_committed_path() {
        let Some(host) = crate::host::host() else { return };
        let over = BLOCK / 2 + 1;
        let (buffer, data) = host.shared_buffer(over).expect("a committed shared buffer");
        // SAFETY: our mapping, `over` bytes long.
        unsafe { data.write(0x7f) };
        drop(buffer);
        if host.mapped_card_memory() {
            let (buffer, data) = host.mapped_card_buffer(over, true).expect("a committed mapped window");
            // SAFETY: as above.
            unsafe { data.write(0x7f) };
            drop(buffer);
        }
        // SAFETY: plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }

    #[test]
    fn staging_spare_limit_caps_16gb_staging() {
        assert_eq!(staging_spare_limit(SPARE_KEPT, false, true, false), 0);
        assert_eq!(staging_spare_limit(SPARE_KEPT, true, false, false), 1);
        assert_eq!(staging_spare_limit(SPARE_KEPT, true, false, true), 0);
        assert_eq!(staging_spare_limit(SPARE_KEPT, false, false, true), 1);
        assert_eq!(staging_spare_limit(SPARE_KEPT, false, false, false), STAGING_KEPT);
    }
}

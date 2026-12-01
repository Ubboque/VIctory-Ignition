use std::collections::BTreeMap;

use crate::error::ThreadError;
use crate::hle::{HleDispatcher, HleId};
use crate::image::LoadedImage;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompatibilityStatus {
    Implemented,
    Partial,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CompatibilityEntry {
    pub service: &'static str,
    pub status: CompatibilityStatus,
    pub note: &'static str,
}

/// CP40 service ledger. `Implemented` means the documented path is exercised
/// by tests or the integrated fixture; `Partial` names the boundary that is
/// still missing; `Unsupported` is never reported as success.
pub const COMPATIBILITY_LEDGER: &[CompatibilityEntry] = &[
    CompatibilityEntry { service: "integer/flag execution", status: CompatibilityStatus::Implemented, note: "block cache and interpreter; differential tests" },
    CompatibilityEntry { service: "sse/sse2 scalar+packed subset", status: CompatibilityStatus::Implemented, note: "movd/movq/movdqu, pxor/por/pand, paddd/psubd, scalar and packed float ops" },
    CompatibilityEntry { service: "sse4/avx execution", status: CompatibilityStatus::Unsupported, note: "no VEX/YMM or general SSE4 instruction decoder/execution yet" },
    CompatibilityEntry { service: "atomic lock-prefixed memory ops", status: CompatibilityStatus::Partial, note: "guest scheduler is cooperative; lock prefix does not add a host concurrency primitive" },
    CompatibilityEntry { service: "persistent guest threads", status: CompatibilityStatus::Partial, note: "contexts/limits/deadlock detection; waits are cooperative and events/mutex/semaphores are absent" },
    CompatibilityEntry { service: "guest TLS callbacks", status: CompatibilityStatus::Partial, note: "validated and counted, not executed" },
    CompatibilityEntry { service: "memory allocation/protection", status: CompatibilityStatus::Partial, note: "bounded guest map and stack allocation; VirtualProtect-style protection is not implemented" },
    CompatibilityEntry { service: "timing/performance counters", status: CompatibilityStatus::Partial, note: "QueryPerformanceCounter/Frequency use a monotonic host clock; guest TSC and title timing protocols remain absent" },
    CompatibilityEntry { service: "thread handles", status: CompatibilityStatus::Partial, note: "GetCurrentThreadId and bounded CloseHandle on guest thread contexts; full kernel handle table absent" },
    CompatibilityEntry { service: "Sleep/XGameRuntimeInitialize", status: CompatibilityStatus::Unsupported, note: "symbolic traps fail closed until a real host service exists; no false success return" },
    CompatibilityEntry { service: "file/storage services", status: CompatibilityStatus::Unsupported, note: "no title storage provider is linked" },
    CompatibilityEntry { service: "module lifecycle", status: CompatibilityStatus::Partial, note: "single PE image lifecycle; dependent module loading is absent" },
    CompatibilityEntry { service: "exception/fault reporting", status: CompatibilityStatus::Partial, note: "precise guest address/mnemonic errors; Windows exception dispatch is absent" },
    CompatibilityEntry { service: "graphics command submission", status: CompatibilityStatus::Implemented, note: "guest records validated then submitted through the persistent renderer fixture" },
    CompatibilityEntry { service: "audio/input", status: CompatibilityStatus::Partial, note: "host null audio and synthetic/XInput boundary; title audio protocol is absent" },
    CompatibilityEntry { service: "shader translation", status: CompatibilityStatus::Implemented, note: "existing DXBC/DXIL translation infrastructure; fixture shader is DXC-compiled" },
    CompatibilityEntry { service: "persistent renderer/session", status: CompatibilityStatus::Implemented, note: "one device/queue/swapchain/registry/caches per integrated boot run" },
];

pub fn compatibility_ledger() -> &'static [CompatibilityEntry] {
    COMPATIBILITY_LEDGER
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThreadState {
    Created,
    Running,
    Exited,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuestThread {
    pub id: u32,
    pub entry: u64,
    pub stack_base: u64,
    pub stack_size: u64,
    pub state: ThreadState,
}

#[derive(Clone, Debug)]
pub struct GuestScheduler {
    limit: usize,
    next_id: u32,
    threads: BTreeMap<u32, GuestThread>,
}

impl GuestScheduler {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            next_id: 1,
            threads: BTreeMap::new(),
        }
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn len(&self) -> usize {
        self.threads.len()
    }

    pub fn is_empty(&self) -> bool {
        self.threads.is_empty()
    }

    pub fn start(&mut self, entry: u64, stack_base: u64, stack_size: u64) -> Result<u32, ThreadError> {
        if self.limit == 0 {
            return Err(ThreadError::ZeroThreadLimit);
        }
        if stack_size == 0 {
            return Err(ThreadError::ZeroStack);
        }
        if self.threads.len() >= self.limit {
            return Err(ThreadError::ThreadLimit { limit: self.limit });
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.threads.insert(
            id,
            GuestThread {
                id,
                entry,
                stack_base,
                stack_size,
                state: ThreadState::Created,
            },
        );
        Ok(id)
    }

    pub fn start_main(&mut self, image: &LoadedImage) -> Result<u32, ThreadError> {
        self.start(image.entry_va, image.stack_base, image.stack_size)
    }

    pub fn initialize_main(&mut self) -> Result<u32, ThreadError> {
        let Some(id) = self.threads.keys().next().copied() else {
            return Err(ThreadError::UnknownThread(0));
        };
        let thread = self
            .threads
            .get_mut(&id)
            .ok_or(ThreadError::UnknownThread(id))?;
        if thread.state != ThreadState::Created {
            return Err(ThreadError::DuplicateThread(id));
        }
        thread.state = ThreadState::Running;
        Ok(id)
    }

    /// Marks a Created thread runnable. The main thread uses
    /// `initialize_main`, which keeps its single-thread startup semantics.
    pub fn activate(&mut self, id: u32) -> Result<(), ThreadError> {
        let thread = self
            .threads
            .get_mut(&id)
            .ok_or(ThreadError::UnknownThread(id))?;
        if thread.state != ThreadState::Created {
            return Err(ThreadError::DuplicateThread(id));
        }
        thread.state = ThreadState::Running;
        Ok(())
    }

    pub fn exit(&mut self, id: u32) -> Result<(), ThreadError> {
        let thread = self
            .threads
            .get_mut(&id)
            .ok_or(ThreadError::UnknownThread(id))?;
        thread.state = ThreadState::Exited;
        Ok(())
    }

    pub fn state(&self, id: u32) -> Option<ThreadState> {
        self.threads.get(&id).map(|thread| thread.state)
    }

    pub fn get(&self, id: u32) -> Option<&GuestThread> {
        self.threads.get(&id)
    }

    pub fn active_count(&self) -> usize {
        self.threads
            .values()
            .filter(|thread| thread.state != ThreadState::Exited)
            .count()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LifecycleState {
    Loaded,
    Initialized,
    Ready,
    Running,
    Presenting,
    Stopped,
}

impl LifecycleState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Loaded => "loaded",
            Self::Initialized => "initialized",
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Presenting => "presenting",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Clone, Debug)]
pub struct TitleRuntime {
    pub image: LoadedImage,
    pub scheduler: GuestScheduler,
    pub lifecycle: LifecycleState,
    pub tls_callbacks_run: usize,
    /// Optional pure metadata parsed from a MicrosoftGame.config-style
    /// manifest. It never authorises a title or changes memory ownership.
    pub manifest: Option<crate::legacy_compat::manifest::TitleManifest>,
    dispatcher: HleDispatcher,
}

impl TitleRuntime {
    pub fn new(image: LoadedImage, max_threads: usize) -> Result<Self, ThreadError> {
        let mut scheduler = GuestScheduler::new(max_threads);
        scheduler.start_main(&image)?;
        Ok(Self {
            image,
            scheduler,
            lifecycle: LifecycleState::Loaded,
            tls_callbacks_run: 0,
            manifest: None,
            dispatcher: HleDispatcher::new(),
        })
    }

    pub fn initialize(&mut self) -> Result<(), ThreadError> {
        self.expect(LifecycleState::Loaded, "loaded")?;
        self.scheduler.initialize_main()?;
        // TLS callbacks are validated addresses; this lifecycle boundary does
        // not execute them. Recording the count keeps that distinction explicit
        // instead of pretending callbacks ran outside the guest machine.
        self.tls_callbacks_run = self.image.tls_callbacks.len();
        self.lifecycle = LifecycleState::Initialized;
        Ok(())
    }

    pub fn mark_ready(&mut self) -> Result<(), ThreadError> {
        self.expect(LifecycleState::Initialized, "initialized")?;
        self.lifecycle = LifecycleState::Ready;
        Ok(())
    }

    pub fn begin_frame(&mut self) -> Result<(), ThreadError> {
        self.expect(LifecycleState::Ready, "ready")?;
        self.lifecycle = LifecycleState::Running;
        Ok(())
    }

    pub fn present(&mut self) -> Result<(), ThreadError> {
        self.expect(LifecycleState::Running, "running")?;
        self.lifecycle = LifecycleState::Presenting;
        Ok(())
    }

    pub fn end_frame(&mut self) -> Result<(), ThreadError> {
        self.expect(LifecycleState::Presenting, "presenting")?;
        self.lifecycle = LifecycleState::Running;
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), ThreadError> {
        if self.lifecycle == LifecycleState::Stopped {
            return Err(ThreadError::InvalidLifecycle {
                expected: "not stopped",
                actual: self.lifecycle.as_str(),
            });
        }
        self.lifecycle = LifecycleState::Stopped;
        Ok(())
    }

    pub fn start_thread(
        &mut self,
        entry: u64,
        stack_base: u64,
        stack_size: u64,
    ) -> Result<u32, ThreadError> {
        if self.lifecycle == LifecycleState::Stopped {
            return Err(ThreadError::InvalidLifecycle {
                expected: "loaded/initialized/ready/running",
                actual: self.lifecycle.as_str(),
            });
        }
        self.scheduler.start(entry, stack_base, stack_size)
    }

    pub fn dispatch(&mut self, id: HleId, args: [u64; 4]) -> Result<u64, ThreadError> {
        self.dispatcher.dispatch(id, args)
    }

    pub fn hle_calls(&self) -> &[HleId] {
        self.dispatcher.calls()
    }

    fn expect(&self, expected: LifecycleState, label: &'static str) -> Result<(), ThreadError> {
        if self.lifecycle == expected {
            Ok(())
        } else {
            Err(ThreadError::InvalidLifecycle {
                expected: label,
                actual: self.lifecycle.as_str(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use crate::hle::{CatalogResolver, HleCatalog, HleFunction};
    use crate::image::{LoadConfig, load};

    fn runtime() -> TitleRuntime {
        let catalog = HleCatalog::default();
        let resolver = CatalogResolver::new(&catalog);
        let image = load(
            &fixture::fixture_bytes(),
            &LoadConfig::default(),
            &resolver,
        )
        .unwrap();
        TitleRuntime::new(image, 4).unwrap()
    }

    #[test]
    fn lifecycle_is_fail_closed_and_ordered() {
        let mut runtime = runtime();
        assert_eq!(runtime.lifecycle, LifecycleState::Loaded);
        assert!(runtime.begin_frame().is_err());
        runtime.initialize().unwrap();
        assert_eq!(runtime.tls_callbacks_run, 0);
        runtime.mark_ready().unwrap();
        runtime.begin_frame().unwrap();
        runtime.present().unwrap();
        runtime.end_frame().unwrap();
        runtime.stop().unwrap();
        assert!(runtime.begin_frame().is_err());
        assert!(runtime.stop().is_err());
    }

    #[test]
    fn guest_threads_are_bounded_and_track_state() {
        let mut runtime = runtime();
        let main = runtime.scheduler.get(1).unwrap();
        assert_eq!(main.entry, runtime.image.entry_va);
        assert_eq!(main.state, ThreadState::Created);
        runtime.initialize().unwrap();
        assert_eq!(
            runtime.scheduler.get(1).unwrap().state,
            ThreadState::Running
        );
        let second = runtime
            .start_thread(runtime.image.entry_va, 0x2000_0000, 0x1000)
            .unwrap();
        assert_eq!(second, 2);
        assert_eq!(runtime.scheduler.active_count(), 2);
        runtime.scheduler.exit(second).unwrap();
        assert_eq!(runtime.scheduler.active_count(), 1);
        assert!(runtime.start_thread(0, 0, 0).is_err());
    }

    #[test]
    fn compatibility_ledger_keeps_partial_and_unsupported_services_explicit() {
        let ledger = compatibility_ledger();
        assert!(ledger.len() >= 10);
        assert!(
            ledger
                .iter()
                .any(|entry| entry.status == CompatibilityStatus::Unsupported)
        );
        assert!(
            ledger
                .iter()
                .any(|entry| entry.status == CompatibilityStatus::Partial)
        );
        assert!(
            ledger
                .iter()
                .any(|entry| entry.service.contains("renderer"))
        );
    }

    #[test]
    fn hle_dispatch_is_symbolic_and_bounded() {
        let mut runtime = runtime();
        let result = runtime
            .dispatch(HleFunction::GetCurrentProcessId.id(), [0; 4])
            .unwrap();
        assert_eq!(result, u64::from(std::process::id()));
        assert_eq!(runtime.hle_calls().len(), 1);
        assert!(runtime.dispatch(HleId(999), [0; 4]).is_err());
    }
}

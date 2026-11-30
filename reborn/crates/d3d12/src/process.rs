//! Process-scoped OS memory counters. These are measurements from the current
//! process, not GPU accounting and not a claim about another process.

use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::DeviceError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessMemory {
    pub committed_bytes: u64,
    pub working_set_bytes: u64,
    pub peak_working_set_bytes: u64,
    pub pagefile_bytes: u64,
    pub peak_pagefile_bytes: u64,
    pub page_fault_count: u32,
}

impl ProcessMemory {
    pub fn report_lines(&self, prefix: &str) -> Vec<String> {
        vec![
            format!(
                "{prefix}process_committed_bytes={} class=measured source=getprocessmemoryinfo",
                self.committed_bytes
            ),
            format!(
                "{prefix}process_working_set_bytes={} class=measured source=getprocessmemoryinfo",
                self.working_set_bytes
            ),
            format!(
                "{prefix}process_peak_working_set_bytes={} class=measured source=getprocessmemoryinfo",
                self.peak_working_set_bytes
            ),
            format!(
                "{prefix}process_pagefile_bytes={} class=measured source=getprocessmemoryinfo",
                self.pagefile_bytes
            ),
            format!(
                "{prefix}process_peak_pagefile_bytes={} class=measured source=getprocessmemoryinfo",
                self.peak_pagefile_bytes
            ),
            format!(
                "{prefix}process_page_fault_count={} class=measured source=getprocessmemoryinfo",
                self.page_fault_count
            ),
            format!(
                "{prefix}hard_page_faults=unavailable class=unavailable source=getprocessmemoryinfo-does-not-separate-hard"
            ),
        ]
    }
}

/// Reads the current process's memory counters. No allocation or wait occurs.
pub fn process_memory() -> Result<ProcessMemory, DeviceError> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: the process handle is the current process pseudo-handle and the
    // output buffer is exactly the structure size declared above.
    unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        )
    }
    .map_err(|e| DeviceError::new("GetProcessMemoryInfo", e))?;
    Ok(ProcessMemory {
        committed_bytes: counters.PrivateUsage as u64,
        working_set_bytes: counters.WorkingSetSize as u64,
        peak_working_set_bytes: counters.PeakWorkingSetSize as u64,
        pagefile_bytes: counters.PagefileUsage as u64,
        peak_pagefile_bytes: counters.PeakPagefileUsage as u64,
        page_fault_count: counters.PageFaultCount,
    })
}

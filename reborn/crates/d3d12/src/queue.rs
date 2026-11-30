//! Real D3D12 command queues and queue-scoped fences.
//!
//! A queue owns its fence object. Values signaled on one queue are never used
//! to advance another queue's fence. This module creates no command lists,
//! submits no work, and does not interact with a game process.

use std::{
    thread,
    time::{Duration, Instant},
};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE, D3D12_COMMAND_LIST_TYPE_COMPUTE, D3D12_COMMAND_LIST_TYPE_COPY,
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_QUEUE_DESC, D3D12_FENCE_FLAG_NONE,
    ID3D12CommandQueue, ID3D12Device, ID3D12Fence,
};

use crate::DeviceError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueKind {
    Graphics,
    Compute,
    Copy,
}

impl QueueKind {
    pub const ALL: [Self; 3] = [Self::Graphics, Self::Compute, Self::Copy];

    pub fn label(self) -> &'static str {
        match self {
            Self::Graphics => "graphics",
            Self::Compute => "compute",
            Self::Copy => "copy",
        }
    }

    fn d3d12_type(self) -> D3D12_COMMAND_LIST_TYPE {
        match self {
            Self::Graphics => D3D12_COMMAND_LIST_TYPE_DIRECT,
            Self::Compute => D3D12_COMMAND_LIST_TYPE_COMPUTE,
            Self::Copy => D3D12_COMMAND_LIST_TYPE_COPY,
        }
    }
}

/// A real command queue with a fence owned by this queue only.
pub struct RealCommandQueue {
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    kind: QueueKind,
    desc: D3D12_COMMAND_QUEUE_DESC,
}

impl RealCommandQueue {
    pub fn kind(&self) -> QueueKind {
        self.kind
    }

    pub fn queue(&self) -> &ID3D12CommandQueue {
        &self.queue
    }

    pub fn fence(&self) -> &ID3D12Fence {
        &self.fence
    }

    /// Signals this queue's own fence. No other queue's fence is touched.
    pub fn signal(&self, value: u64) -> Result<u64, DeviceError> {
        validate_fence_value(value)?;
        unsafe { self.queue.Signal(&self.fence, value) }
            .map_err(|error| DeviceError::new("ID3D12CommandQueue::Signal", error))?;
        Ok(value)
    }

    pub fn completed_value(&self) -> Result<u64, DeviceError> {
        let value = unsafe { self.fence.GetCompletedValue() };
        validate_fence_value(value)?;
        Ok(value)
    }

    /// Bounded wait for a queue-local fence value. This is an explicit probe
    /// operation; registry methods never wait while holding a lock.
    pub fn wait_for(&self, value: u64, timeout: Duration) -> Result<WaitResult, DeviceError> {
        validate_fence_value(value)?;
        let started = Instant::now();
        loop {
            let observed = self.completed_value()?;
            if observed >= value {
                return Ok(WaitResult::Ready {
                    needed: value,
                    observed,
                    wall_ms: wall_ms(started.elapsed()),
                });
            }
            if started.elapsed() >= timeout {
                return Ok(WaitResult::Timeout {
                    needed: value,
                    observed,
                    wall_ms: wall_ms(started.elapsed()),
                });
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!("queue_kind={} class=policy-input", self.kind.label()),
            format!(
                "queue_type_ordinal={} class=measured source=d3d12_command_queue_desc",
                self.desc.Type.0
            ),
            format!(
                "queue_node_mask={} class=measured source=d3d12_command_queue_desc",
                self.desc.NodeMask
            ),
            "fence_scope=queue-local class=contract".to_string(),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WaitResult {
    Ready {
        needed: u64,
        observed: u64,
        wall_ms: f64,
    },
    Timeout {
        needed: u64,
        observed: u64,
        wall_ms: f64,
    },
}

impl WaitResult {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    pub fn report_lines(&self, kind: QueueKind) -> Vec<String> {
        let (status, needed, observed, wall_ms) = match *self {
            Self::Ready {
                needed,
                observed,
                wall_ms,
            } => ("ready", needed, observed, wall_ms),
            Self::Timeout {
                needed,
                observed,
                wall_ms,
            } => ("timeout", needed, observed, wall_ms),
        };
        vec![
            format!("queue_kind={} class=policy-input", kind.label()),
            format!("fence_wait_status={status} class=measured source=queue_fence_probe"),
            format!("fence_value_needed={needed} class=measured source=queue_signal"),
            format!("fence_value_observed={observed} class=measured source=get_completed_value"),
            format!("fence_wait_wall_ms={wall_ms:.3} class=measured source=std_instant"),
        ]
    }
}

fn wall_ms(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
}

fn validate_fence_value(value: u64) -> Result<(), DeviceError> {
    if value == u64::MAX {
        Err(DeviceError::new(
            "queue fence",
            "device-removal sentinel cannot be a completion or target",
        ))
    } else {
        Ok(())
    }
}

/// Creates one real command queue and one real fence owned by that queue.
pub fn create_command_queue(
    device: &ID3D12Device,
    kind: QueueKind,
) -> Result<RealCommandQueue, DeviceError> {
    let desc = D3D12_COMMAND_QUEUE_DESC {
        Type: kind.d3d12_type(),
        ..Default::default()
    };
    let queue = unsafe { device.CreateCommandQueue(&desc) }
        .map_err(|error| DeviceError::new("CreateCommandQueue", error))?;
    let fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
        .map_err(|error| DeviceError::new("CreateFence", error))?;
    Ok(RealCommandQueue {
        queue,
        fence,
        kind,
        desc,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_loss_is_never_a_ready_fence() {
        assert!(validate_fence_value(u64::MAX).is_err());
        assert!(validate_fence_value(0).is_ok());
        assert!(validate_fence_value(u64::MAX - 1).is_ok());
    }

    #[test]
    fn queue_kinds_have_distinct_labels_and_types() {
        let labels: Vec<&str> = QueueKind::ALL.iter().map(|kind| kind.label()).collect();
        assert_eq!(labels, vec!["graphics", "compute", "copy"]);
        assert_ne!(
            QueueKind::Graphics.d3d12_type(),
            QueueKind::Compute.d3d12_type()
        );
        assert_ne!(
            QueueKind::Compute.d3d12_type(),
            QueueKind::Copy.d3d12_type()
        );
    }

    #[test]
    fn wait_result_report_is_labeled_and_does_not_claim_frames() {
        let result = WaitResult::Ready {
            needed: 1,
            observed: 1,
            wall_ms: 0.25,
        };
        assert!(result.is_ready());
        let lines = result.report_lines(QueueKind::Graphics);
        assert_eq!(lines.len(), 5);
        assert!(lines[1].contains("fence_wait_status=ready class=measured"));
        assert!(lines[4].contains("class=measured source=std_instant"));
        assert!(lines.iter().all(|line| !line.contains("fps")));
    }
}

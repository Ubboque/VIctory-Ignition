//! Bounded deterministic submission model.
//!
//! This is not a D3D12 command queue. It models the ownership and limits that
//! a real submission adapter must preserve: one open native frame at a time,
//! bounded in-flight batches, queue-tagged fences, and no global mutable state.

use std::collections::VecDeque;

use victory_reborn_core::{Bytes, Fence, FenceSerial, FrameId, QueueId, ResourceId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubmissionError {
    FrameAlreadyOpen,
    StaleFrame,
    QueueFull,
    NoOpenFrame,
    TooManyItems,
    TooManyBytes,
    EmptyFrame,
    UnknownFence(Fence),
    CompletionOutOfOrder(Fence),
}

impl core::fmt::Display for SubmissionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::FrameAlreadyOpen => write!(f, "a submission frame is already open"),
            Self::StaleFrame => write!(f, "submission frame is stale or out of order"),
            Self::QueueFull => write!(f, "bounded submission queue is full"),
            Self::NoOpenFrame => write!(f, "no submission frame is open"),
            Self::TooManyItems => write!(f, "submission item limit exceeded"),
            Self::TooManyBytes => write!(f, "submission byte limit exceeded"),
            Self::EmptyFrame => write!(f, "empty submission frame"),
            Self::UnknownFence(fence) => write!(f, "unknown submission fence {fence:?}"),
            Self::CompletionOutOfOrder(fence) => {
                write!(f, "submission fence {fence:?} is not next in flight")
            }
        }
    }
}

impl std::error::Error for SubmissionError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SubmitItem {
    pub resource: ResourceId,
    pub queue: QueueId,
    pub bytes: Bytes,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubmissionBatch {
    pub id: u64,
    pub frame: FrameId,
    pub fence: Fence,
    pub items: Vec<SubmitItem>,
    pub bytes: Bytes,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SubmissionStats {
    pub in_flight: usize,
    pub submitted_batches: u64,
    pub completed_batches: u64,
    pub rejected_submissions: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SubmissionLimits {
    pub max_in_flight: usize,
    pub max_items_per_frame: usize,
    pub max_bytes_per_frame: Bytes,
}

impl SubmissionLimits {
    /// Bounds for the target hardware. These are policy limits, not measured
    /// device capabilities or frame timings.
    pub const fn bounded_for_target(upload_ring_bytes: Bytes) -> Self {
        Self {
            max_in_flight: 2,
            max_items_per_frame: 512,
            max_bytes_per_frame: upload_ring_bytes,
        }
    }
}

/// One bounded submission queue. A real device adapter may own one of these
/// per queue, but it must keep the same frame identity and fence pairing.
#[derive(Clone, Debug)]
pub struct SubmissionQueue {
    limits: SubmissionLimits,
    open: Option<(FrameId, Vec<SubmitItem>, Bytes)>,
    last_frame: Option<FrameId>,
    next_batch: u64,
    in_flight: VecDeque<SubmissionBatch>,
    stats: SubmissionStats,
}

impl SubmissionQueue {
    pub fn new(limits: SubmissionLimits) -> Result<Self, SubmissionError> {
        if limits.max_in_flight == 0 || limits.max_items_per_frame == 0 {
            return Err(SubmissionError::QueueFull);
        }
        Ok(Self {
            limits,
            open: None,
            last_frame: None,
            next_batch: 1,
            in_flight: VecDeque::with_capacity(limits.max_in_flight),
            stats: SubmissionStats::default(),
        })
    }

    pub fn limits(&self) -> SubmissionLimits {
        self.limits
    }

    /// Validates a prospective frame's items without mutating queue state. The
    /// frame-loop dispatcher uses this before `begin_frame` so an oversized
    /// frame cannot leave an open frame behind.
    pub fn preflight_items(&self, items: &[SubmitItem]) -> Result<(), SubmissionError> {
        if items.len() > self.limits.max_items_per_frame {
            return Err(SubmissionError::TooManyItems);
        }
        let mut total: Bytes = 0;
        for item in items {
            total = total.saturating_add(item.bytes);
            if total > self.limits.max_bytes_per_frame {
                return Err(SubmissionError::TooManyBytes);
            }
        }
        Ok(())
    }

    /// Opens one native frame. Displayed/FG frames never call this method.
    pub fn begin_frame(&mut self, frame: FrameId) -> Result<(), SubmissionError> {
        if self.open.is_some() {
            self.stats.rejected_submissions = self.stats.rejected_submissions.saturating_add(1);
            return Err(SubmissionError::FrameAlreadyOpen);
        }
        if let Some(last) = self.last_frame
            && frame <= last
        {
            self.stats.rejected_submissions = self.stats.rejected_submissions.saturating_add(1);
            return Err(SubmissionError::StaleFrame);
        }
        if self.in_flight.len() >= self.limits.max_in_flight {
            self.stats.rejected_submissions = self.stats.rejected_submissions.saturating_add(1);
            return Err(SubmissionError::QueueFull);
        }
        self.open = Some((frame, Vec::new(), 0));
        Ok(())
    }

    pub fn push(&mut self, item: SubmitItem) -> Result<(), SubmissionError> {
        let Some((_, items, bytes)) = self.open.as_mut() else {
            self.stats.rejected_submissions = self.stats.rejected_submissions.saturating_add(1);
            return Err(SubmissionError::NoOpenFrame);
        };
        if items.len() >= self.limits.max_items_per_frame {
            self.stats.rejected_submissions = self.stats.rejected_submissions.saturating_add(1);
            return Err(SubmissionError::TooManyItems);
        }
        let next = bytes.saturating_add(item.bytes);
        if next > self.limits.max_bytes_per_frame {
            self.stats.rejected_submissions = self.stats.rejected_submissions.saturating_add(1);
            return Err(SubmissionError::TooManyBytes);
        }
        items.push(item);
        *bytes = next;
        Ok(())
    }

    /// Closes the frame and publishes a queue-tagged fence. No wait is
    /// performed here; completion is supplied externally.
    pub fn end_frame(
        &mut self,
        queue: QueueId,
        serial: FenceSerial,
    ) -> Result<SubmissionBatch, SubmissionError> {
        let Some((frame, items, bytes)) = self.open.take() else {
            self.stats.rejected_submissions = self.stats.rejected_submissions.saturating_add(1);
            return Err(SubmissionError::NoOpenFrame);
        };
        if items.is_empty() {
            self.stats.rejected_submissions = self.stats.rejected_submissions.saturating_add(1);
            return Err(SubmissionError::EmptyFrame);
        }
        let batch = SubmissionBatch {
            id: self.next_batch,
            frame,
            fence: Fence::new(queue, serial),
            items,
            bytes,
        };
        self.next_batch = self.next_batch.saturating_add(1);
        self.last_frame = Some(frame);
        self.in_flight.push_back(batch.clone());
        self.stats.submitted_batches = self.stats.submitted_batches.saturating_add(1);
        Ok(batch)
    }

    /// Completes the next in-flight batch only when the producing queue and
    /// serial match. Later fences may complete on the device, but settlement
    /// stays in submission order as it must for deferred writes and retire.
    pub fn complete(&mut self, fence: Fence) -> Result<SubmissionBatch, SubmissionError> {
        let Some(head) = self.in_flight.front() else {
            return Err(SubmissionError::UnknownFence(fence));
        };
        if head.fence != fence {
            if self.in_flight.iter().any(|batch| batch.fence == fence) {
                self.stats.rejected_submissions = self.stats.rejected_submissions.saturating_add(1);
                return Err(SubmissionError::CompletionOutOfOrder(fence));
            }
            return Err(SubmissionError::UnknownFence(fence));
        }
        let batch = self.in_flight.pop_front().expect("front was checked above");
        self.stats.completed_batches = self.stats.completed_batches.saturating_add(1);
        Ok(batch)
    }

    pub fn stats(&self) -> SubmissionStats {
        let mut stats = self.stats;
        stats.in_flight = self.in_flight.len();
        stats
    }

    pub fn in_flight_frames(&self) -> Vec<FrameId> {
        self.in_flight.iter().map(|batch| batch.frame).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> SubmissionLimits {
        SubmissionLimits {
            max_in_flight: 2,
            max_items_per_frame: 2,
            max_bytes_per_frame: 128,
        }
    }

    fn item(id: u64, bytes: Bytes) -> SubmitItem {
        SubmitItem {
            resource: ResourceId::new(id),
            queue: QueueId::GRAPHICS,
            bytes,
        }
    }

    fn publish(queue: &mut SubmissionQueue, frame: u64, serial: u64) -> SubmissionBatch {
        queue.begin_frame(FrameId::new(frame)).unwrap();
        queue.push(item(frame, 32)).unwrap();
        queue
            .end_frame(QueueId::GRAPHICS, FenceSerial::new(serial))
            .unwrap()
    }

    #[test]
    fn frame_identity_is_strictly_increasing() {
        let mut queue = SubmissionQueue::new(limits()).unwrap();
        let batch = publish(&mut queue, 10, 100);
        assert_eq!(batch.frame, FrameId::new(10));
        assert_eq!(
            queue.begin_frame(FrameId::new(10)),
            Err(SubmissionError::StaleFrame)
        );
        assert_eq!(
            queue.begin_frame(FrameId::new(9)),
            Err(SubmissionError::StaleFrame)
        );
        assert!(queue.begin_frame(FrameId::new(11)).is_ok());
    }

    #[test]
    fn in_flight_batches_are_bounded() {
        let mut queue = SubmissionQueue::new(limits()).unwrap();
        publish(&mut queue, 1, 1);
        publish(&mut queue, 2, 2);
        assert_eq!(
            queue.begin_frame(FrameId::new(3)),
            Err(SubmissionError::QueueFull)
        );
        let batch = queue
            .complete(Fence::new(QueueId::GRAPHICS, FenceSerial::new(1)))
            .unwrap();
        assert_eq!(batch.frame, FrameId::new(1));
        assert!(queue.begin_frame(FrameId::new(3)).is_ok());
    }

    #[test]
    fn submission_limits_fail_closed() {
        let mut queue = SubmissionQueue::new(limits()).unwrap();
        queue.begin_frame(FrameId::new(1)).unwrap();
        queue.push(item(1, 64)).unwrap();
        queue.push(item(2, 64)).unwrap();
        assert_eq!(queue.push(item(3, 1)), Err(SubmissionError::TooManyItems));
        assert_eq!(
            queue.begin_frame(FrameId::new(2)),
            Err(SubmissionError::FrameAlreadyOpen)
        );
        let batch = queue
            .end_frame(QueueId::GRAPHICS, FenceSerial::new(1))
            .unwrap();
        assert_eq!(batch.bytes, 128);
    }

    #[test]
    fn byte_limit_is_enforced_without_overflow() {
        let mut queue = SubmissionQueue::new(limits()).unwrap();
        queue.begin_frame(FrameId::new(1)).unwrap();
        queue.push(item(1, u64::MAX)).unwrap_err();
        queue.push(item(2, 129)).unwrap_err();
        assert_eq!(
            queue.end_frame(QueueId::GRAPHICS, FenceSerial::new(1)),
            Err(SubmissionError::EmptyFrame)
        );
    }

    #[test]
    fn fences_are_queue_and_serial_specific() {
        let mut queue = SubmissionQueue::new(limits()).unwrap();
        let batch = publish(&mut queue, 1, 7);
        assert_eq!(
            queue.complete(Fence::new(QueueId::COMPUTE, FenceSerial::new(7))),
            Err(SubmissionError::UnknownFence(Fence::new(
                QueueId::COMPUTE,
                FenceSerial::new(7)
            )))
        );
        assert_eq!(
            queue.complete(Fence::new(QueueId::GRAPHICS, FenceSerial::new(8))),
            Err(SubmissionError::UnknownFence(Fence::new(
                QueueId::GRAPHICS,
                FenceSerial::new(8)
            )))
        );
        assert_eq!(queue.complete(batch.fence).unwrap(), batch);
    }

    #[test]
    fn settlement_is_only_allowed_in_submission_order() {
        let mut queue = SubmissionQueue::new(limits()).unwrap();
        let first = publish(&mut queue, 1, 1);
        let second = publish(&mut queue, 2, 2);
        assert_eq!(
            queue.complete(second.fence),
            Err(SubmissionError::CompletionOutOfOrder(second.fence))
        );
        assert_eq!(queue.stats().in_flight, 2);
        assert_eq!(queue.complete(first.fence).unwrap(), first);
        assert_eq!(queue.complete(second.fence).unwrap(), second);
        assert_eq!(queue.stats().completed_batches, 2);
    }

    #[test]
    fn preflight_rejects_oversized_frames_without_mutating_state() {
        let queue = SubmissionQueue::new(limits()).unwrap();
        assert_eq!(
            queue.preflight_items(&[item(1, 129)]),
            Err(SubmissionError::TooManyBytes)
        );
        assert_eq!(
            queue.preflight_items(&[item(1, 32), item(2, 32), item(3, 1)]),
            Err(SubmissionError::TooManyItems)
        );
        assert_eq!(queue.preflight_items(&[item(1, 128)]), Ok(()));
        assert_eq!(queue.stats().in_flight, 0);
        assert_eq!(queue.stats().rejected_submissions, 0);
    }
}

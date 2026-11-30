//! Checked completion for host GPU work. A signalled event alone does not
//! prove that the requested fence value completed (events can be stale).

use windows::Win32::Foundation::{
    E_FAIL, E_INVALIDARG, HANDLE, WAIT_EVENT, WAIT_FAILED, WAIT_OBJECT_0,
};
use windows::Win32::Graphics::Direct3D12::ID3D12Fence;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED;
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
use windows::core::{Error, Result};

fn checked_value(value: u64) -> Result<u64> {
    if value == u64::MAX {
        Err(Error::new(
            DXGI_ERROR_DEVICE_REMOVED,
            "GPU fence reports device removal",
        ))
    } else {
        Ok(value)
    }
}

pub(crate) fn completed(fence: &ID3D12Fence) -> Result<u64> {
    // SAFETY: a query on a live COM object.
    checked_value(unsafe { fence.GetCompletedValue() })
}

fn wait_for(
    target: u64,
    mut read: impl FnMut() -> Result<u64>,
    register: impl FnOnce() -> Result<()>,
    wait: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if target == u64::MAX {
        return Err(Error::new(
            E_INVALIDARG,
            "Device-removal sentinel is not a fence target",
        ));
    }
    if checked_value(read()?)? >= target {
        return Ok(());
    }
    register()?;
    wait()?;
    if checked_value(read()?)? < target {
        return Err(Error::new(
            E_FAIL,
            "Fence event signalled before the requested value completed",
        ));
    }
    Ok(())
}

/// The caller must own a live event used exclusively for this wait. It must
/// have successfully signalled `target` on the queue before calling this.
pub(crate) fn wait(fence: &ID3D12Fence, event: HANDLE, target: u64) -> Result<()> {
    wait_for(
        target,
        || completed(fence),
        // SAFETY: the caller owns the live event for the duration of this wait.
        || unsafe { fence.SetEventOnCompletion(target, event) },
        || {
            // SAFETY: the event remains live and exclusive throughout the wait.
            let status = unsafe { WaitForSingleObject(event, INFINITE) };
            check_wait_status(status)
        },
    )
}

fn check_wait_status(status: WAIT_EVENT) -> Result<()> {
    match status {
        WAIT_OBJECT_0 => Ok(()),
        WAIT_FAILED => Err(Error::from_thread()),
        _ => Err(Error::new(
            E_FAIL,
            format!("Unexpected GPU fence wait status: {:#x}", status.0),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_signalled_event_is_a_successful_wait() {
        use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_TIMEOUT};
        assert!(check_wait_status(WAIT_OBJECT_0).is_ok());
        assert!(check_wait_status(WAIT_TIMEOUT).is_err());
        assert!(check_wait_status(WAIT_ABANDONED).is_err());
        assert!(check_wait_status(WAIT_EVENT(0x1234)).is_err());
    }

    #[test]
    fn invalid_windows_handle_preserves_the_wait_error() {
        use windows::Win32::Foundation::ERROR_INVALID_HANDLE;
        // SAFETY: a null handle is deliberately invalid; no object is accessed.
        let status = unsafe { WaitForSingleObject(HANDLE::default(), 0) };
        assert_eq!(status, WAIT_FAILED);
        assert_eq!(
            check_wait_status(status).unwrap_err().code(),
            ERROR_INVALID_HANDLE.to_hresult()
        );
    }

    #[test]
    fn completed_fence_skips_event_registration_and_wait() {
        wait_for(
            7,
            || Ok(8),
            || panic!("already completed"),
            || panic!("already completed"),
        )
        .unwrap();
    }

    #[test]
    fn registration_failure_does_not_wait_or_accept_completion() {
        let error = wait_for(
            7,
            || Ok(6),
            || Err(E_INVALIDARG.into()),
            || panic!("registration failed"),
        );
        assert_eq!(error.unwrap_err().code(), E_INVALIDARG);
    }

    #[test]
    fn wait_failure_is_propagated_without_rechecking() {
        let mut reads = 0;
        let error = wait_for(
            7,
            || {
                reads += 1;
                Ok(6)
            },
            || Ok(()),
            || Err(E_FAIL.into()),
        );
        assert_eq!(error.unwrap_err().code(), E_FAIL);
        assert_eq!(reads, 1);
    }

    #[test]
    fn signalled_event_requires_the_requested_fence_value() {
        assert!(wait_for(7, || Ok(6), || Ok(()), || Ok(())).is_err());
        let mut values = [6, 7].into_iter();
        wait_for(7, || Ok(values.next().unwrap()), || Ok(()), || Ok(())).unwrap();
    }

    #[test]
    fn removal_before_or_during_wait_is_never_completion() {
        let error = wait_for(
            7,
            || Ok(u64::MAX),
            || panic!("device lost"),
            || panic!("device lost"),
        );
        assert_eq!(error.unwrap_err().code(), DXGI_ERROR_DEVICE_REMOVED);
        let mut values = [6, u64::MAX].into_iter();
        let error = wait_for(7, || Ok(values.next().unwrap()), || Ok(()), || Ok(()));
        assert_eq!(error.unwrap_err().code(), DXGI_ERROR_DEVICE_REMOVED);
    }

    #[test]
    fn sentinel_is_rejected_as_a_target() {
        let error = wait_for(
            u64::MAX,
            || panic!("invalid target"),
            || panic!("invalid target"),
            || panic!("invalid target"),
        );
        assert_eq!(error.unwrap_err().code(), E_INVALIDARG);
    }
}

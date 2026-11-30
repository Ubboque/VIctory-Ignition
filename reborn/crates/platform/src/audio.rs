//! Native winmm waveOut output boundary (not WASAPI).
//!
//! `waveOut` is the stable 16-bit PCM device API on Windows and is sufficient
//! for the runtime's signed-16 frame boundary. The sink owns its device handle,
//! prepared header and sample buffer; nothing is stored in guest memory or the
//! renderer. A missing device is reported, never silently converted to success.

use std::thread;
use std::time::{Duration, Instant};

use victory_reborn_runtime::{AudioFormat, AudioFrame, AudioSink};
use windows_sys::Win32::Media::Audio::{
    CALLBACK_NULL, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_DONE,
    waveOutClose, waveOutGetNumDevs, waveOutOpen, waveOutPrepareHeader, waveOutReset,
    waveOutUnprepareHeader, waveOutWrite,
};

struct Pending {
    header: WAVEHDR,
    samples: Vec<u8>,
}

pub struct WaveOutAudioSink {
    handle: Option<HWAVEOUT>,
    format: AudioFormat,
    pending: Option<Box<Pending>>,
}

impl WaveOutAudioSink {
    pub fn device_count() -> u32 {
        // SAFETY: no pointers, no lifetime.
        unsafe { waveOutGetNumDevs() }
    }

    pub fn open(format: AudioFormat) -> Result<Self, String> {
        if format.channels == 0 || format.channels > 8 || format.sample_rate == 0 {
            return Err("audio format has an invalid channel count or sample rate".into());
        }
        if Self::device_count() == 0 {
            return Err("no waveOut audio device is present".into());
        }
        let block_align = format
            .channels
            .checked_mul(2)
            .ok_or("audio block alignment overflow")?;
        let average = format
            .sample_rate
            .checked_mul(u32::from(block_align))
            .ok_or("audio average byte rate overflow")?;
        let wave = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: format.channels,
            nSamplesPerSec: format.sample_rate,
            nAvgBytesPerSec: average,
            nBlockAlign: block_align,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut handle = std::ptr::null_mut();
        // SAFETY: a valid format pointer and an output handle. CALLBACK_NULL
        // means winmm will not call back into this process.
        let result = unsafe { waveOutOpen(&mut handle, WAVE_MAPPER, &wave, 0, 0, CALLBACK_NULL) };
        if result != 0 || handle.is_null() {
            return Err(format!("waveOutOpen failed with code {result}"));
        }
        Ok(Self {
            handle: Some(handle),
            format,
            pending: None,
        })
    }

    fn wait_pending(&mut self, timeout: Duration) -> Result<(), String> {
        let Some(handle) = self.handle else {
            return Err("audio sink is closed".into());
        };
        let Some(pending) = self.pending.as_mut() else {
            return Ok(());
        };
        let started = Instant::now();
        loop {
            if pending.header.dwFlags & WHDR_DONE != 0 {
                break;
            }
            if started.elapsed() > timeout {
                return Err("waveOut buffer did not complete".into());
            }
            thread::sleep(Duration::from_millis(1));
        }
        // SAFETY: the header points at the retained sample buffer and the
        // device is still open; completion was observed.
        let result = unsafe {
            waveOutUnprepareHeader(
                handle,
                &mut pending.header,
                std::mem::size_of::<WAVEHDR>() as u32,
            )
        };
        if result != 0 {
            return Err(format!("waveOutUnprepareHeader failed with code {result}"));
        }
        self.pending = None;
        Ok(())
    }
}

impl AudioSink for WaveOutAudioSink {
    fn submit(&mut self, frame: &AudioFrame) -> Result<(), String> {
        if frame.format != self.format {
            return Err("audio frame format differs from the open device format".into());
        }
        if frame.samples.is_empty()
            || !frame
                .samples
                .len()
                .is_multiple_of(usize::from(frame.format.channels))
        {
            return Err("audio sample count is not a whole number of frames".into());
        }
        self.wait_pending(Duration::from_secs(2))?;
        let handle = self.handle.ok_or("audio sink is closed")?;
        let mut samples = Vec::with_capacity(frame.samples.len() * 2);
        for sample in &frame.samples {
            samples.extend_from_slice(&sample.to_le_bytes());
        }
        let mut pending = Box::new(Pending {
            header: WAVEHDR::default(),
            samples,
        });
        pending.header.dwBufferLength = pending.samples.len() as u32;
        pending.header.lpData = pending.samples.as_mut_ptr().cast();
        // SAFETY: both calls receive the boxed header and live sample buffer;
        // winmm retains neither after WHDR_DONE.
        unsafe {
            let prepared = waveOutPrepareHeader(
                handle,
                &mut pending.header,
                std::mem::size_of::<WAVEHDR>() as u32,
            );
            if prepared != 0 {
                return Err(format!("waveOutPrepareHeader failed with code {prepared}"));
            }
            let written = waveOutWrite(
                handle,
                &mut pending.header,
                std::mem::size_of::<WAVEHDR>() as u32,
            );
            if written != 0 {
                let _ = waveOutUnprepareHeader(
                    handle,
                    &mut pending.header,
                    std::mem::size_of::<WAVEHDR>() as u32,
                );
                return Err(format!("waveOutWrite failed with code {written}"));
            }
        }
        self.pending = Some(pending);
        Ok(())
    }
}

impl Drop for WaveOutAudioSink {
    fn drop(&mut self) {
        if let Some(handle) = self.handle {
            // SAFETY: the handle is owned by this sink. Reset stops playback;
            // the bounded wait gives the driver a chance to return the buffer.
            unsafe {
                waveOutReset(handle);
            }
            let _ = self.wait_pending(Duration::from_secs(1));
            if let Some(pending) = self.pending.take() {
                // The driver still owns the prepared buffer after the bounded
                // reset wait. Closing the device or dropping the header/sample
                // buffer would be unsound, so intentionally retain both for
                // the process lifetime instead of freeing live driver memory.
                std::mem::forget(pending);
                self.handle = None;
                return;
            }
            // SAFETY: no buffer remains after wait_pending; close exactly once.
            unsafe {
                waveOutClose(handle);
            }
            self.handle = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_formats_before_opening_a_device() {
        assert!(
            WaveOutAudioSink::open(AudioFormat {
                sample_rate: 0,
                channels: 2,
            })
            .is_err()
        );
        assert!(
            WaveOutAudioSink::open(AudioFormat {
                sample_rate: 48_000,
                channels: 0,
            })
            .is_err()
        );
    }
}

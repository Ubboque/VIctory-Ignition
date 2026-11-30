#![forbid(unsafe_code)]
//! Runtime input and audio boundaries.
//!
//! The actual title controller/audio backends are outside Reborn. These traits
//! let an authorised adapter supply frames without leaking platform handles
//! into the renderer. The synthetic implementations are deterministic test
//! fixtures, not evidence of title input or audio.

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ControllerFrame {
    pub buttons: u32,
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
    pub left_trigger: u8,
    pub right_trigger: u8,
}

pub const BUTTON_MENU: u32 = 1 << 0;
pub const BUTTON_ACCEPT: u32 = 1 << 1;
pub const BUTTON_CANCEL: u32 = 1 << 2;

pub trait ControllerSource {
    fn poll(&mut self, frame: u64) -> Result<ControllerFrame, String>;
}

/// Deterministic controller used by the runtime fixture. It opens a menu on a
/// fixed frame, moves the camera with the left stick, and presses Accept once.
#[derive(Clone, Debug)]
pub struct SyntheticController {
    pub menu_frame: u64,
    pub accept_frame: u64,
}

impl Default for SyntheticController {
    fn default() -> Self {
        Self {
            menu_frame: 120,
            accept_frame: 420,
        }
    }
}

impl ControllerSource for SyntheticController {
    fn poll(&mut self, frame: u64) -> Result<ControllerFrame, String> {
        let mut buttons = 0;
        if frame >= self.menu_frame {
            buttons |= BUTTON_MENU;
        }
        if frame >= self.accept_frame {
            buttons |= BUTTON_ACCEPT;
        }
        let phase = (frame as f32 * 0.017).sin();
        Ok(ControllerFrame {
            buttons,
            left_x: (phase * 16000.0) as i16,
            left_y: ((phase * 0.7).cos() * 12000.0) as i16,
            ..Default::default()
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioFrame {
    pub format: AudioFormat,
    pub samples: Vec<i16>,
}

/// Audio submission boundary. `NullAudioSink` consumes frames and reports a
/// measured submission count; it is intentionally silent and is not a claim
/// that title audio or an audio device was integrated.
pub trait AudioSink {
    fn submit(&mut self, frame: &AudioFrame) -> Result<(), String>;
}

#[derive(Clone, Debug, Default)]
pub struct NullAudioSink {
    pub frames: u64,
    pub samples: u64,
}

impl NullAudioSink {
    pub fn new() -> Self {
        Self::default()
    }
}

impl AudioSink for NullAudioSink {
    fn submit(&mut self, frame: &AudioFrame) -> Result<(), String> {
        if frame.format.channels == 0 || frame.format.sample_rate == 0 {
            return Err("audio format has a zero channel count or sample rate".into());
        }
        if !frame
            .samples
            .len()
            .is_multiple_of(usize::from(frame.format.channels))
        {
            return Err("audio sample count is not a whole number of frames".into());
        }
        self.frames = self.frames.saturating_add(1);
        self.samples = self.samples.saturating_add(frame.samples.len() as u64);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_controller_changes_state_at_scripted_frames() {
        let mut source = SyntheticController {
            menu_frame: 10,
            accept_frame: 20,
        };
        assert_eq!(source.poll(0).unwrap().buttons, 0);
        assert_ne!(source.poll(10).unwrap().buttons & BUTTON_MENU, 0);
        assert_ne!(source.poll(20).unwrap().buttons & BUTTON_ACCEPT, 0);
    }

    #[test]
    fn null_audio_is_silent_but_validates_frames() {
        let mut sink = NullAudioSink::new();
        let frame = AudioFrame {
            format: AudioFormat {
                sample_rate: 48_000,
                channels: 2,
            },
            samples: vec![0; 960],
        };
        sink.submit(&frame).unwrap();
        assert_eq!(sink.frames, 1);
        assert_eq!(sink.samples, 960);
        assert!(
            sink.submit(&AudioFrame {
                format: frame.format,
                samples: vec![0; 3],
            })
            .is_err()
        );
    }
}

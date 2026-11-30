//! XInput controller backend. One explicit slot; no hidden device capture.

use victory_reborn_runtime::input_audio::{BUTTON_ACCEPT, BUTTON_CANCEL, BUTTON_MENU};
use victory_reborn_runtime::{ControllerFrame, ControllerSource};
use windows_sys::Win32::UI::Input::XboxController::{
    XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK, XINPUT_GAMEPAD_DPAD_DOWN,
    XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT, XINPUT_GAMEPAD_DPAD_UP,
    XINPUT_GAMEPAD_START, XINPUT_STATE, XInputGetState,
};

#[derive(Clone, Debug)]
pub struct XInputController {
    slot: u32,
    connected: bool,
}

impl XInputController {
    pub const fn new(slot: u32) -> Self {
        Self {
            slot,
            connected: false,
        }
    }

    pub const fn slot(&self) -> u32 {
        self.slot
    }

    /// One nonblocking probe. XInput returns nonzero for an empty slot.
    pub fn probe(&mut self) -> bool {
        let mut state = XINPUT_STATE::default();
        // SAFETY: XInput fills the supplied state; the slot is bounded below.
        let result = if self.slot < 4 {
            unsafe { XInputGetState(self.slot, &mut state) }
        } else {
            1
        };
        self.connected = result == 0;
        self.connected
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }
}

impl ControllerSource for XInputController {
    fn poll(&mut self, _frame: u64) -> Result<ControllerFrame, String> {
        if !self.probe() {
            return Err(format!("no XInput controller on slot {}", self.slot));
        }
        let mut state = XINPUT_STATE::default();
        // A second call avoids storing an FFI struct in controller state.
        // SAFETY: same bounded slot and live output as probe().
        if unsafe { XInputGetState(self.slot, &mut state) } != 0 {
            self.connected = false;
            return Err(format!(
                "XInput controller on slot {} disappeared",
                self.slot
            ));
        }
        let pad = state.Gamepad;
        let mut buttons = 0;
        for (host, logical) in [
            (XINPUT_GAMEPAD_START, BUTTON_MENU),
            (XINPUT_GAMEPAD_BACK, BUTTON_CANCEL),
            (XINPUT_GAMEPAD_A, BUTTON_ACCEPT),
            (XINPUT_GAMEPAD_DPAD_UP, 1 << 3),
            (XINPUT_GAMEPAD_DPAD_DOWN, 1 << 4),
            (XINPUT_GAMEPAD_DPAD_LEFT, 1 << 5),
            (XINPUT_GAMEPAD_DPAD_RIGHT, 1 << 6),
        ] {
            if pad.wButtons & host != 0 {
                buttons |= logical;
            }
        }
        if pad.wButtons & XINPUT_GAMEPAD_B != 0 {
            buttons |= BUTTON_CANCEL;
        }
        let stick = |value: i16| (f32::from(value) / 32767.0).clamp(-1.0, 1.0);
        Ok(ControllerFrame {
            buttons,
            left_x: (stick(pad.sThumbLX) * 32767.0) as i16,
            left_y: (stick(pad.sThumbLY) * 32767.0) as i16,
            right_x: (stick(pad.sThumbRX) * 32767.0) as i16,
            right_y: (stick(pad.sThumbRY) * 32767.0) as i16,
            left_trigger: pad.bLeftTrigger,
            right_trigger: pad.bRightTrigger,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_range_slot_is_not_probed() {
        let mut controller = XInputController::new(4);
        assert!(!controller.probe());
        assert!(!controller.is_connected());
    }
}

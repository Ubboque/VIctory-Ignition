//! The console's audio DSP (`chad.dll`): streams that convolve blocks of
//! float samples with an impulse response (reverb), or run other block
//! transforms, on a coprocessor.
//!
//! A title connects once with a memory block for the DSP, activates
//! streams, and submits one command per block (gains, an input and an
//! output buffer). Activation hands back a status block whose second word is
//! the ticket of the last completed command and whose fourth is its result;
//! the title checks it one block later and treats a late command as an
//! overrun. Commands complete when submitted here.
//!
//! A convolution stream's impulse response is in the hardware's own
//! partitioned frequency-domain layout, which is not known, so its output is
//! silence (reverb returns are dry). Silence loses a feature routed through
//! one altogether (a phone call's voice, say), so `VICTORY_DSP_DRY=1` passes
//! the input through with the command's gains instead: audible, unfiltered.
//!
//! Each response is named in the log once, when its stream is activated: its
//! first eight values, its largest and mean magnitude, and its mean step
//! between neighbours over that mean. A response in time order is smooth —
//! its neighbours are close, so the step is well under 1 — where frequencies
//! side by side are unrelated to their neighbours (a step of 0.7 to 1.3).
//! `VICTORY_DSP_IR_DUMP=<dir>` writes each response out whole
//! (`<n>-<kind>-<floats>.ir`, f32 little-endian), to try its layout on one
//! session's own data.
//!
//! A stream of any other kind is a block transform: the title hands it an
//! input block and reads an output one. Its exact math is not documented
//! either, but its purpose is an effect on a signal that is already there
//! (the phone's earpiece filter, a radio's band limit), so the input is
//! passed through with the command's gains. That keeps such a voice audible
//! instead of silent; it is not the transform's own response.
// shortcut: no convolution or exact block transform. The pass-through is
// audible but unfiltered; replace it when a title's transform is known.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::Mutex;

use super::xasync::E_INVALIDARG;
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleModule, hle_export};

const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;

const CONVOLUTION: u32 = 1;
/// Option bits that need a stereo stream, and one convolution refuses.
const STEREO_OPTIONS: u32 = 2 | 8;
const NOT_FOR_CONVOLUTION: u32 = 4;


pub struct Dsp {
    max_streams: u32,
    active: Mutex<u32>,
}

/// What activation describes.
#[repr(C, packed)]
pub struct StreamDesc {
    kind: u32,
    options: u32,
    frames: u32,
    channels: u32,
    ir_floats: u32,
    ir: *const f32,
}

/// The status block a stream's owner polls.
#[repr(C)]
pub struct Status {
    submitted: u32,
    completed: u32,
    reserved: u32,
    result: HRESULT,
}

pub struct Stream {
    dsp: *mut Dsp,
    kind: u32,
    frames: u32,
    channels: u32,
    status: Box<Status>,
}

/// One block of work.
#[repr(C)]
pub struct Command {
    gains: [f32; 2],
    input: *const f32,
    output: *mut f32,
    reserved: u64,
}

pub extern "system" fn XDspConnectWithMaximumStreamLimit(
    base: *mut c_void,
    base_length: u32,
    ir_seconds: u32,
    max_streams: u32,
    max_channels: u32,
    out: *mut *mut Dsp,
) -> HRESULT {
    if base.is_null()
        || !(0x1_0000..=0x1F40_0000).contains(&base_length)
        || ir_seconds > 0x80
        || max_streams > 0x100
        || max_channels > 2
    {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    tracing::info!(
        base_length,
        ir_seconds,
        max_streams,
        max_channels,
        "audio DSP connected"
    );
    let dsp = Box::new(Dsp {
        max_streams,
        active: Mutex::new(0),
    });
    // SAFETY: checked non-null.
    unsafe { out.write(Box::into_raw(dsp)) };
    S_OK
}

pub extern "system" fn XDspDisconnect(dsp: *mut Dsp) -> HRESULT {
    if dsp.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XDspConnectWithMaximumStreamLimit`; disconnected
    // once, after its streams.
    drop(unsafe { Box::from_raw(dsp) });
    S_OK
}

fn valid(desc: &StreamDesc) -> bool {
    let (kind, options, frames, channels) = (desc.kind, desc.options, desc.frames, desc.channels);
    let shape = if kind == CONVOLUTION {
        (1..=2).contains(&channels)
            && matches!(frames, 0x200 | 0x400)
            && options & NOT_FOR_CONVOLUTION == 0
    } else {
        channels == 1 && matches!(frames, 0x200 | 0x400 | 0x800)
    };
    shape && (options & STEREO_OPTIONS == 0 || channels == 2)
}

pub extern "system" fn XDspActivate(
    dsp: *mut Dsp,
    desc: *const StreamDesc,
    status: *mut *const Status,
    stream: *mut *mut Stream,
) -> HRESULT {
    if status.is_null() || stream.is_null() {
        return E_POINTER;
    }
    if dsp.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes its description.
    let desc = unsafe { &*desc };
    if !valid(desc) {
        return E_INVALIDARG;
    }
    let (kind, options, frames, channels) = (desc.kind, desc.options, desc.frames, desc.channels);
    // (packed: copied out before it reaches a record)
    let ir_floats = desc.ir_floats;
    // Before the stream is made: the title's response, `ir_floats` floats.
    note_response(kind, frames, ir_floats, desc.ir);
    // The first activation of each kind at info: a feature that sounds silent can
    // be checked against whether its stream reached us at all, in a release log.
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let bit = 1u64 << kind.min(63);
    if SEEN.fetch_or(bit, std::sync::atomic::Ordering::Relaxed) & bit == 0 {
        tracing::info!(
            kind,
            options,
            frames,
            channels,
            ir_floats,
            "audio DSP stream activated (first of its kind)"
        );
    }
    tracing::debug!(
        kind,
        options,
        frames,
        channels,
        "audio DSP stream activated"
    );
    {
        // SAFETY: a connection from `XDspConnectWithMaximumStreamLimit`.
        let dsp = unsafe { &*dsp };
        let mut active = dsp.active.lock().unwrap_or_else(|e| e.into_inner());
        if *active >= dsp.max_streams {
            return E_OUTOFMEMORY;
        }
        *active += 1;
    }
    let new = Box::new(Stream {
        dsp,
        kind,
        frames: desc.frames,
        channels: desc.channels,
        status: Box::new(Status {
            submitted: 0,
            completed: 0,
            reserved: 0,
            result: S_OK,
        }),
    });
    // SAFETY: checked non-null.
    unsafe {
        status.write(&*new.status);
        stream.write(Box::into_raw(new));
    }
    S_OK
}

pub extern "system" fn XDspDeactivate(stream: *mut Stream) -> HRESULT {
    if stream.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XDspActivate`; deactivated once.
    let stream = unsafe { Box::from_raw(stream) };
    // SAFETY: the connection outlives its streams.
    let dsp = unsafe { &*stream.dsp };
    *dsp.active.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
    S_OK
}

/// Completes the command at once: a convolution's output is silence (its
/// input with the command's gains with `VICTORY_DSP_DRY=1`), a block
/// transform's is its input with the command's gains.
pub extern "system" fn XDspSubmitCommand(
    stream: *mut Stream,
    command: *const Command,
    ticket: *mut u32,
) -> HRESULT {
    if stream.is_null() || command.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a stream from `XDspActivate`, the title's command.
    let (stream, command) = unsafe { (&mut *stream, &*command) };
    if !command.output.is_null() {
        let samples = (stream.frames * stream.channels) as usize;
        if command.input.is_null() {
            // SAFETY: the title's output buffer holds one block of the stream.
            unsafe { std::ptr::write_bytes(command.output, 0, samples) };
        } else if !passes(stream.kind) {
            // The partitioned frequency-domain impulse response is not known.
            // SAFETY: as above.
            unsafe { std::ptr::write_bytes(command.output, 0, samples) };
        } else {
            note_transform(stream.kind, stream.frames, stream.channels, &command.gains);
            // SAFETY: both buffers hold one block of the stream, and the
            // output does not overlap the input (the title's command names
            // separate ones).
            unsafe {
                let (input, output) = (command.input, command.output);
                let channels = (stream.channels as usize).clamp(1, 2);
                for i in 0..samples {
                    let gain = command.gains[i % channels];
                    output.add(i).write(input.add(i).read() * gain);
                }
            }
        }
    }
    let status = &mut *stream.status;
    let next = status.submitted.wrapping_add(1);
    // SAFETY: the status block is read by title code on other threads.
    unsafe {
        std::ptr::write_volatile(&mut status.submitted, next);
        std::ptr::write_volatile(&mut status.result, S_OK);
        std::ptr::write_volatile(&mut status.completed, next);
    }
    if !ticket.is_null() {
        // SAFETY: optional out parameter.
        unsafe { ticket.write(next) };
    }
    S_OK
}

/// Whether a command on a stream of `kind` passes its input through with the
/// command's gains: a block transform's always, a convolution's only with
/// `VICTORY_DSP_DRY=1`.
///
/// The response's partitioned frequency-domain layout is not known here, so a
/// convolution's output is silence by default: right for a reverb send,
/// whose return is mixed beside the dry signal, and wrong for a feature that
/// is routed through the stream alone (a phone call's voice, say), which the
/// switch makes audible instead, unfiltered.
fn passes(kind: u32) -> bool {
    kind != CONVOLUTION || dry()
}

/// `VICTORY_DSP_DRY=1`: convolution streams pass their input through (off
/// by default: silence, as before).
fn dry() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_DSP_DRY").is_some_and(|v| v != "0"))
}

/// An impulse response's shape, as the log names it.
#[derive(Debug)]
struct Shape {
    /// Its first eight values.
    first: [f32; 8],
    /// Its largest magnitude.
    max: f32,
    /// Its mean magnitude.
    mean: f32,
    /// Its mean step between neighbours over `mean`: well under 1 for a
    /// response in time order, 0.7 to 1.3 for frequencies side by side (see
    /// the module's comment).
    step: f32,
}

/// [`Shape`] of an impulse response.
fn profile(ir: &[f32]) -> Shape {
    let first = std::array::from_fn(|i| ir.get(i).copied().unwrap_or(0.0));
    let max = ir.iter().fold(0.0, |m: f32, &v| m.max(v.abs()));
    let mean = if ir.is_empty() {
        0.0
    } else {
        ir.iter().map(|v| v.abs()).sum::<f32>() / ir.len() as f32
    };
    let step = if ir.len() < 2 || mean == 0.0 {
        0.0
    } else {
        ir.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f32>() / (ir.len() - 1) as f32 / mean
    };
    Shape {
        first,
        max,
        mean,
        step,
    }
}

/// A response's fingerprint: the bytes of its floats, hashed. A second stream
/// with the same response is not named twice; one with another response of
/// the same size is.
fn fingerprint(ir: &[f32]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for v in ir {
        for b in v.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

/// Names a response's shape in the log, once for each size: a room's
/// response in time order and the hardware's partitioned layout can be told
/// apart by it (see the module's comment).
fn note_response(kind: u32, frames: u32, ir_floats: u32, ir: *const f32) {
    // The longest response a connection allows: `ir_seconds` of 0x80 at the
    // fastest rate is under a million floats, and a title that named more
    // than this has lied about its buffer, which is not read past.
    const MOST: u32 = 4 << 20;
    if kind != CONVOLUTION || ir.is_null() || ir_floats == 0 {
        return;
    }
    if ir_floats > MOST {
        tracing::info!(ir_floats, "audio DSP impulse response not read: longer than any response");
        return;
    }
    // SAFETY: the title's response, `ir_floats` floats long as its
    // description says, read while its stream is activated.
    let ir = unsafe { std::slice::from_raw_parts(ir, ir_floats as usize) };
    let id = fingerprint(ir);
    static SEEN: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if seen.contains(&id) {
            return;
        }
        seen.push(id);
    }
    let shape = profile(ir);
    tracing::info!(
        kind,
        frames,
        ir_floats,
        ?shape,
        "audio DSP impulse response"
    );
    #[cfg(feature = "diagnostics")]
    dump_response(kind, ir_floats, ir);
}

/// `VICTORY_DSP_IR_DUMP=<dir>`: writes each response out whole
/// (`<n>-<kind>-<floats>.ir`: f32, little-endian), to try its layout on the
/// session's own data. Its size and kind are in the name, and its shape is in
/// the log line above.
#[cfg(feature = "diagnostics")]
fn dump_response(kind: u32, ir_floats: u32, ir: &[f32]) {
    let Some(dir) = std::env::var_os("VICTORY_DSP_IR_DUMP") else {
        return;
    };
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::path::PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&dir);
    let bytes: Vec<u8> = ir.iter().flat_map(|v| v.to_le_bytes()).collect();
    let path = dir.join(format!("{n:02}-{kind}-{ir_floats}.ir"));
    if let Err(e) = std::fs::write(&path, &bytes) {
        tracing::info!(path = %path.display(), %e, "audio DSP impulse response not dumped");
    }
}

/// The first transform command of each stream kind is named in the log: a
/// title's feature that sounds silent can be traced to whether its stream
/// reached us at all.
fn note_transform(kind: u32, frames: u32, channels: u32, gains: &[f32; 2]) {
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let bit = 1u64 << kind.min(63);
    if SEEN.fetch_or(bit, std::sync::atomic::Ordering::Relaxed) & bit == 0 {
        tracing::info!(
            kind,
            frames,
            channels,
            gains = ?gains,
            "audio DSP transform command passed through"
        );
    }
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "dsp",
        dlls: &["chad.dll"],
        exports: vec![
            hle_export!(XDspConnectWithMaximumStreamLimit),
            hle_export!(XDspDisconnect),
            hle_export!(XDspActivate),
            hle_export!(XDspDeactivate),
            hle_export!(XDspSubmitCommand),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A convolution is silent by default (a reverb send), and a block
    /// transform passes its input through.
    #[test]
    fn a_convolution_is_silent_unless_it_is_to_pass_through() {
        // A test must not set the switch for the whole process: other tests
        // here run at the same time.
        if std::env::var_os("VICTORY_DSP_DRY").is_none_or(|v| v == "0") {
            assert!(!passes(CONVOLUTION));
        }
        assert!(passes(2));
    }

    /// A deterministic value in [0, 1) for a test: no random generator, so a
    /// failure is always the same failure.
    fn noise(mut x: u32) -> f32 {
        x ^= x >> 16;
        x = x.wrapping_mul(0x7feb_352d);
        x ^= x >> 15;
        x = x.wrapping_mul(0x846c_a68b);
        x ^= x >> 16;
        (x >> 8) as f32 / 16_777_216.0
    }

    /// A response in time order has neighbours that are close; frequencies
    /// side by side do not. The step between neighbours is what tells the two
    /// layouts apart, so its meaning is pinned here rather than assumed.
    #[test]
    fn a_response_in_time_order_is_smoother_than_frequencies_side_by_side() {
        let timed: Vec<f32> = (0..4096)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                (t * 880.0).sin() * (-t * 8.0).exp()
            })
            .collect();
        let shape = profile(&timed);
        assert!(shape.step < 0.2, "time order: step {}", shape.step);
        assert!(shape.max > 0.5);
        let mixed: Vec<f32> = (0..4096).map(|i| noise(i as u32) * 2.0 - 1.0).collect();
        let shape = profile(&mixed);
        assert!(shape.step > 0.5, "unrelated neighbours: step {}", shape.step);
        assert_ne!(fingerprint(&timed), fingerprint(&mixed));
        assert_eq!(profile(&[]).mean, 0.0);
        assert_eq!(profile(&[1.0]).step, 0.0);
        assert_eq!(fingerprint(&[]), 0xcbf2_9ce4_8422_2325);
    }

    #[test]
    fn convolution_stream_as_the_title_drives_it() {
        let mut base = vec![0u8; 0x10_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                base.as_mut_ptr().cast(),
                0x10_0000,
                24,
                0x80,
                1,
                &mut dsp
            ),
            S_OK
        );
        let ir = vec![0f32; 0x800];
        // Stereo convolution with option 2, as the title asks for.
        let desc = StreamDesc {
            kind: CONVOLUTION,
            options: 2,
            frames: 0x400,
            channels: 2,
            ir_floats: 0x800,
            ir: ir.as_ptr(),
        };
        let (mut status, mut stream) = (std::ptr::null(), std::ptr::null_mut());
        assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut stream), S_OK);
        let mut output = vec![1f32; 0x800];
        let input = vec![0.5f32; 0x800];
        let command = Command {
            gains: [1.0, 1.0],
            input: input.as_ptr(),
            output: output.as_mut_ptr(),
            reserved: 0,
        };
        let mut ticket = 0;
        assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
        // SAFETY: the stream's status block.
        let (completed, result) = unsafe { ((*status).completed, (*status).result) };
        assert_eq!((completed, result), (ticket, S_OK));
        assert!(output.iter().all(|&s| s == 0.0));
        assert_eq!(XDspDeactivate(stream), S_OK);

        // Mono streams refuse stereo options; transforms are mono only.
        let bad = StreamDesc {
            channels: 1,
            ..desc
        };
        assert_eq!(
            XDspActivate(dsp, &bad, &mut status, &mut stream),
            E_INVALIDARG
        );
        let transform = StreamDesc {
            kind: 2,
            options: 0,
            channels: 1,
            ir_floats: 0,
            ir: std::ptr::null(),
            ..desc
        };
        assert_eq!(
            XDspActivate(dsp, &transform, &mut status, &mut stream),
            S_OK
        );
        // A transform's block comes back with the command's gains, not silence:
        // a feature routed through it (a phone call's earpiece, say) stays audible.
        let mut mono_out = vec![7f32; transform.frames as usize];
        let mono_in: Vec<f32> = (0..transform.frames as usize)
            .map(|i| i as f32 / transform.frames as f32)
            .collect();
        let command = Command {
            gains: [0.5, 0.5],
            input: mono_in.as_ptr(),
            output: mono_out.as_mut_ptr(),
            reserved: 0,
        };
        let mut ticket = 0;
        assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
        for (i, (&got, &want)) in mono_out.iter().zip(mono_in.iter()).enumerate() {
            assert_eq!(got, want * 0.5, "sample {i}");
        }
        // A transform asked for without input still writes its whole block.
        let silent = Command {
            input: std::ptr::null(),
            ..command
        };
        assert_eq!(XDspSubmitCommand(stream, &silent, &mut ticket), S_OK);
        assert!(mono_out.iter().all(|&s| s == 0.0));
        assert_eq!(XDspDeactivate(stream), S_OK);
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }
}

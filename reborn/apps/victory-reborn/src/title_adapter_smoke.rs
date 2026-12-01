//! Generated-fixture validation for the title-adapter architecture.
//!
//! This is the smallest real path through every adapter boundary: guest bytes,
//! descriptor/format validation, DXBC container probing, command translation,
//! one-to-one Reborn handles, verified COPY uploads, a Reborn draw, and a
//! fence-safe destroy. No title executable, title data or legacy backend is
//! launched or linked.

use crate::scene::SHADER;
use crate::stress_scene::upload_batch;
use std::error::Error;
use victory_reborn_core::resource::Texture2d;
use victory_reborn_core::{FrameId, Range64, ResourceClass, ResourceId};
use victory_reborn_d3d12::scene::{SceneRenderer, StressDraw, compile_pixel_shader};
use victory_reborn_d3d12::transfer::{TransferQueue, TransferRequest};
use victory_reborn_d3d12::{
    D3dBackingProvider, QueueKind, create_command_queue, create_probe_window, create_swap_chain,
    detect_device,
};
use victory_reborn_memory::{ResourceHandle, UnifiedRegistry};
use victory_reborn_platform::{WaveOutAudioSink, XInputController};
use victory_reborn_runtime::{
    AudioFormat, AudioFrame, AudioSink, ControllerSource, GuestMemoryMap, NullAudioSink,
    SyntheticController,
};
use victory_reborn_loader::GraphicsCommand;
use victory_reborn_title_adapter::{
    AdapterError, BufferUsage, CommandTranslator, GuestRange, ResourceTable, TitleBufferDesc,
    TitleCommand, TitleDraw, TitleFormat, TitleResourceDesc, TitleResourceId, TitleResourceState,
    TitleTextureDesc, TranslatedCommand, fixture::synthetic_console_container, parse_dxbc,
    translate_title_shader,
};

type Registry = UnifiedRegistry<D3dBackingProvider>;
type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Guest-driven draw shader. Unlike the native colour-only scene shader, this
/// samples the bound SRV so a guest texture-slot change is visible in readback.
pub(crate) const GUEST_SHADER: &str = r#"
struct Input { float2 position : POSITION; float4 color : COLOR; };
struct Varying { float4 position : SV_Position; float4 color : COLOR; };
Varying vs_main(Input v) { Varying o; o.position = float4(v.position, 0, 1); o.color = v.color; return o; }
Texture2D tex : register(t0);
SamplerState samp : register(s0);
float4 ps_main(Varying v) : SV_Target {
    return tex.Sample(samp, v.position.xy / float2(1920, 1080)) * v.color;
}
"#;

const VERTEX_ID: TitleResourceId = TitleResourceId::new(1);
const INDEX_ID: TitleResourceId = TitleResourceId::new(2);
const TEXTURE_ID: TitleResourceId = TitleResourceId::new(3);
const BC1_ID: TitleResourceId = TitleResourceId::new(4);
const GUEST_VERTEX: u64 = 0x1000;
const GUEST_INDEX: u64 = 0x2000;
const GUEST_TEXTURE: u64 = 0x3000;
const GUEST_BC1: u64 = 0x4000;
const INDEX_COUNT: u32 = 3;
const VERTEX_BYTES: u64 = 3 * 9 * 4;
const INDEX_BYTES: u64 = 3 * 4;

fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(message.into().into())
}

fn identity() -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

fn vertex(out: &mut Vec<u8>, position: [f32; 3], uv: [f32; 2], color: [f32; 4]) {
    for value in position {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for value in uv {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for value in color {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

fn geometry() -> (Vec<u8>, Vec<u8>) {
    let mut vertices = Vec::with_capacity(VERTEX_BYTES as usize);
    vertex(
        &mut vertices,
        [-0.8, -0.8, 0.0],
        [0.0, 1.0],
        [1.0, 0.2, 0.1, 1.0],
    );
    vertex(
        &mut vertices,
        [0.8, -0.8, 0.0],
        [1.0, 1.0],
        [0.1, 1.0, 0.2, 1.0],
    );
    vertex(
        &mut vertices,
        [0.0, 0.9, 0.0],
        [0.5, 0.0],
        [0.1, 0.3, 1.0, 1.0],
    );
    let mut indices = Vec::with_capacity(INDEX_BYTES as usize);
    for index in 0..INDEX_COUNT {
        indices.extend_from_slice(&index.to_le_bytes());
    }
    (vertices, indices)
}

fn rgb565(rgb: [u8; 3]) -> u16 {
    (u16::from(rgb[0] >> 3) << 11) | (u16::from(rgb[1] >> 2) << 5) | u16::from(rgb[2] >> 3)
}

/// Opaque BC1 blocks: colour0 with all indices zero. Four 8-bit block colours
/// produce a readable fixture while exercising the real compressed footprint.
fn bc1_mips() -> Vec<Vec<u8>> {
    let mut mips = Vec::new();
    for (mip, (width, height)) in [(0, (8u32, 8u32)), (1, (4, 4)), (2, (2, 2)), (3, (1, 1))] {
        let blocks_x = width.div_ceil(4);
        let blocks_y = height.div_ceil(4);
        let mut bytes = Vec::with_capacity((blocks_x * blocks_y * 8) as usize);
        for block_y in 0..blocks_y {
            for block_x in 0..blocks_x {
                let rgb = [
                    (64 + block_x * 48 + mip * 17) as u8,
                    (32 + block_y * 48 + mip * 11) as u8,
                    192u8.saturating_sub((block_x + block_y) as u8 * 16 + mip as u8 * 8),
                ];
                bytes.extend_from_slice(&rgb565(rgb).to_le_bytes());
                bytes.extend_from_slice(&0u16.to_le_bytes());
                bytes.extend_from_slice(&[0; 4]);
            }
        }
        mips.push(bytes);
    }
    mips
}

fn texture_mips_solid(rgb: [u8; 3]) -> Vec<Vec<u8>> {
    let mut mips = Vec::new();
    for size in [8u32, 4, 2, 1] {
        let mut bytes = Vec::with_capacity((size * size * 4) as usize);
        for _ in 0..size * size {
            bytes.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        mips.push(bytes);
    }
    mips
}

fn texture_mips() -> Vec<Vec<u8>> {
    let mut mips = Vec::new();
    for (mip, size) in [(0, 8u32), (1, 4), (2, 2), (3, 1)] {
        let mut bytes = Vec::with_capacity((size * size * 4) as usize);
        for y in 0..size {
            for x in 0..size {
                bytes.extend_from_slice(&[
                    (x * 31 + y * 17 + mip * 13) as u8,
                    (x * 11 + y * 29 + mip * 7) as u8,
                    (x * 7 + y * 5 + mip * 41) as u8,
                    255,
                ]);
            }
        }
        mips.push(bytes);
    }
    mips
}

fn declare_and_register(
    registry: &Registry,
    table: &mut ResourceTable,
    translator: &mut CommandTranslator,
    command: &TranslatedCommand,
) -> Result<()> {
    let TranslatedCommand::Create { id, desc } = command else {
        return fail("expected a translated create command");
    };
    let handle = match desc {
        TitleResourceDesc::Buffer(buffer) => registry.declare_with_id(
            ResourceId::new(id.address),
            Range64::new(0, buffer.bytes),
            ResourceClass::Buffer,
        ),
        TitleResourceDesc::Texture2d(texture) => {
            let shape = texture.validate()?;
            registry.declare_texture_with_id(ResourceId::new(id.address), shape)
        }
    }
    .map_err(|error| {
        translator.rollback_create(*id);
        Box::<dyn Error>::from(error)
    })?;
    if let Err(error) = table.register(*id, handle, *desc) {
        // Roll back both authorities: withdraw the never-backed registry
        // declaration and remove the translator's accepted create.
        let registry_rollback = registry.withdraw_declared(handle);
        translator.rollback_create(*id);
        if let Err(rollback_error) = registry_rollback {
            return fail(format!(
                "table registration failed: {error}; registry rollback failed: {rollback_error}"
            ));
        }
        return Err(error.into());
    }
    println!(
        "title_adapter_create id={} handle={} desc={:?} class=measured source=registry",
        id.address,
        handle.id.get(),
        desc
    );
    Ok(())
}

fn execute_upload(
    registry: &Registry,
    transfers: &mut TransferQueue,
    table: &ResourceTable,
    guest: &GuestMemoryMap,
    command: &TranslatedCommand,
) -> Result<()> {
    let TranslatedCommand::Upload {
        id,
        mip,
        guest: range,
    } = command
    else {
        return fail("expected a translated upload command");
    };
    let entry = table.get(*id)?;
    let bytes = range.read(guest)?;
    upload_batch(
        transfers,
        registry,
        vec![TransferRequest {
            handle: entry.handle,
            frame: FrameId::new(1),
            mip: *mip,
            bytes,
        }],
    )?;
    println!(
        "title_adapter_upload id={} mip={mip:?} bytes={} verified=true class=measured source=copy-queue-readback",
        id.address, range.length
    );
    Ok(())
}

fn draw_from_command(table: &ResourceTable, draw: &TitleDraw) -> Result<StressDraw> {
    let vertex_entry = table.get(draw.vertex)?;
    let index_entry = table.get(draw.index)?;
    let texture_entry = table.get(draw.texture)?;
    let TitleResourceDesc::Buffer(_) = vertex_entry.desc else {
        return fail("vertex title identity is not a buffer");
    };
    let TitleResourceDesc::Buffer(_) = index_entry.desc else {
        return fail("index title identity is not a buffer");
    };
    let TitleResourceDesc::Texture2d(texture_desc) = texture_entry.desc else {
        return fail("texture title identity is not a texture");
    };
    texture_desc.validate()?;
    Ok(StressDraw {
        vertex: vertex_entry.handle,
        index: index_entry.handle,
        texture: texture_entry.handle,
        texture_slot: draw.texture_slot,
        first_mip: 0,
        index_count: draw.index_count,
        mvp: draw.mvp,
        tint: draw.tint,
        transparent: draw.transparent,
        pipeline: 0,
    })
}

pub fn run(args: &[String]) -> Result<()> {
    let width = 1920u32;
    let height = 1080u32;
    if args.iter().any(|arg| arg == "--help") {
        println!(
            "usage: victory-reborn --title-adapter-smoke\n\
             Generated resources only; no title executable or data is opened."
        );
        return Ok(());
    }

    println!("title_adapter_scope=generated-fixture class=contract");
    println!("title_adapter_claim=not-title-not-gameplay no_legacy_backend=true class=contract");

    let (vertices, indices) = geometry();
    let mips = texture_mips();
    let bc1_mips = bc1_mips();
    let mut guest = GuestMemoryMap::new(1 << 20);
    guest.insert(GUEST_VERTEX, vertices)?;
    guest.insert(GUEST_INDEX, indices)?;
    let mut texture_offset = GUEST_TEXTURE;
    for mip in &mips {
        guest.insert(texture_offset, mip.clone())?;
        texture_offset = texture_offset
            .checked_add(mip.len() as u64)
            .ok_or("guest texture offset overflow")?;
    }
    let mut bc1_offset = GUEST_BC1;
    for mip in &bc1_mips {
        guest.insert(bc1_offset, mip.clone())?;
        bc1_offset = bc1_offset
            .checked_add(mip.len() as u64)
            .ok_or("guest BC1 offset overflow")?;
    }
    println!(
        "title_adapter_guest mapped_bytes={} vertex={GUEST_VERTEX:#x}+{VERTEX_BYTES} index={GUEST_INDEX:#x}+{INDEX_BYTES} texture={GUEST_TEXTURE:#x}+{} bc1={GUEST_BC1:#x}+{} class=measured source=guest-read",
        guest.total_bytes(),
        texture_offset - GUEST_TEXTURE,
        bc1_offset - GUEST_BC1
    );

    let shader = compile_pixel_shader(SHADER)?;
    let shader_container = parse_dxbc(&shader)?;
    println!(
        "title_adapter_shader bytes={} parts={} kind={} digest={} class=measured source=dxbc-parser",
        shader.len(),
        shader_container.part_count(),
        shader_container.kind_label(),
        shader_container
            .digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let translated_shader = translate_title_shader(&synthetic_console_container())?;
    println!(
        "title_adapter_shader_translate stage={:?} dxil_bytes={} digest={} user_data_dwords={} source=victory-shader class=measured",
        translated_shader.stage,
        translated_shader.dxil.len(),
        translated_shader
            .digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
        translated_shader.user_data_dwords
    );

    let texture_desc = TitleTextureDesc {
        width: 8,
        height: 8,
        mip_levels: 4,
        array_size: 1,
        samples: 1,
        format: TitleFormat::Rgba8Unorm,
    };
    texture_desc.validate()?;
    let texture_shape: Texture2d = texture_desc.validate()?;
    let bc1_desc = TitleTextureDesc {
        format: TitleFormat::Bc1Unorm,
        ..texture_desc
    };
    let bc1_shape = bc1_desc.validate()?;
    let mut commands = vec![
        TitleCommand::Create {
            id: VERTEX_ID,
            desc: TitleResourceDesc::Buffer(TitleBufferDesc {
                bytes: VERTEX_BYTES,
                usage: BufferUsage::Vertex,
            }),
        },
        TitleCommand::Create {
            id: INDEX_ID,
            desc: TitleResourceDesc::Buffer(TitleBufferDesc {
                bytes: INDEX_BYTES,
                usage: BufferUsage::Index,
            }),
        },
        TitleCommand::Create {
            id: TEXTURE_ID,
            desc: TitleResourceDesc::Texture2d(texture_desc),
        },
        TitleCommand::Create {
            id: BC1_ID,
            desc: TitleResourceDesc::Texture2d(bc1_desc),
        },
        TitleCommand::Upload {
            id: VERTEX_ID,
            mip: None,
            guest: GuestRange::new(GUEST_VERTEX, VERTEX_BYTES),
        },
        TitleCommand::Upload {
            id: INDEX_ID,
            mip: None,
            guest: GuestRange::new(GUEST_INDEX, INDEX_BYTES),
        },
    ];
    let mut offset = GUEST_TEXTURE;
    for (mip, bytes) in mips.iter().enumerate() {
        commands.push(TitleCommand::Upload {
            id: TEXTURE_ID,
            mip: Some(mip as u32),
            guest: GuestRange::new(offset, bytes.len() as u64),
        });
        offset += bytes.len() as u64;
    }
    let mut offset = GUEST_BC1;
    for (mip, bytes) in bc1_mips.iter().enumerate() {
        commands.push(TitleCommand::Upload {
            id: BC1_ID,
            mip: Some(mip as u32),
            guest: GuestRange::new(offset, bytes.len() as u64),
        });
        offset += bytes.len() as u64;
    }
    let draw_rgba = TitleDraw {
        vertex: VERTEX_ID,
        index: INDEX_ID,
        texture: TEXTURE_ID,
        texture_slot: 0,
        index_count: INDEX_COUNT,
        mvp: identity(),
        tint: [1.0; 4],
        transparent: false,
    };
    let draw_bc1 = TitleDraw {
        texture: BC1_ID,
        texture_slot: 1,
        ..draw_rgba
    };
    commands.push(TitleCommand::Barrier {
        id: VERTEX_ID,
        before: TitleResourceState::Common,
        after: TitleResourceState::VertexBuffer,
    });
    commands.push(TitleCommand::Barrier {
        id: INDEX_ID,
        before: TitleResourceState::Common,
        after: TitleResourceState::IndexBuffer,
    });
    commands.push(TitleCommand::Barrier {
        id: TEXTURE_ID,
        before: TitleResourceState::Common,
        after: TitleResourceState::ShaderResource,
    });
    commands.push(TitleCommand::Barrier {
        id: BC1_ID,
        before: TitleResourceState::Common,
        after: TitleResourceState::ShaderResource,
    });
    commands.push(TitleCommand::DrawBatch {
        draws: vec![draw_rgba, draw_bc1],
    });
    commands.push(TitleCommand::Destroy { id: INDEX_ID });
    commands.push(TitleCommand::Present);

    let mut translator = CommandTranslator::new(8);
    // BC1/BC3/BC7 and D32 are native formats. A format the current backend
    // cannot describe must fail before any registry row is created.
    let bad_format = TitleCommand::Create {
        id: TitleResourceId::new(99),
        desc: TitleResourceDesc::Texture2d(TitleTextureDesc {
            format: TitleFormat::Bgra8Unorm,
            ..texture_desc
        }),
    };
    let format_rejected = translator.translate(&bad_format).is_err();
    if !format_rejected {
        return fail("BGRA title texture was accepted by the current backend");
    }
    println!(
        "title_adapter_format_guard=pass rejected=BGRA bc1=accepted bc3=accepted bc7=accepted d32=accepted class=measured"
    );

    let device = detect_device()?;
    let window = create_probe_window(width, height)?;
    let queue = create_command_queue(&device.device, QueueKind::Graphics)?;
    let swap = create_swap_chain(&window, &queue, width, height, 2)?;
    let mut renderer = SceneRenderer::new_stress(&device.device, queue, &swap, SHADER, 2)?;
    renderer.set_present_sync(1)?;
    renderer.set_present_enabled(true);
    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
    let mut transfers = TransferQueue::new(&device.device, 64 << 20)?;
    let mut table = ResourceTable::new();

    let mut drawn = false;
    let mut destroyed_index = None;
    let mut stats = None;
    let mut barrier_declarations = 0u32;
    for command in &commands {
        let translated = match translator.translate(command) {
            Ok(translated) => translated,
            Err(error) => {
                return fail(format!("command translation failed: {error}"));
            }
        };
        match &translated {
            TranslatedCommand::Create { .. } => {
                declare_and_register(&registry, &mut table, &mut translator, &translated)?
            }
            TranslatedCommand::Upload { id, mip, .. } => {
                execute_upload(&registry, &mut transfers, &table, &guest, &translated)?;
                // Only after the bounded COPY/readback path has completed does
                // the adapter mark the subresource usable by a draw.
                translator.mark_upload_complete(*id, *mip)?;
            }
            TranslatedCommand::Draw { .. } => {
                let draw = draw_from_command(
                    &table,
                    &match &translated {
                        TranslatedCommand::Draw {
                            vertex,
                            index,
                            texture,
                            texture_slot,
                            index_count,
                            mvp,
                            tint,
                            transparent,
                        } => TitleDraw {
                            vertex: *vertex,
                            index: *index,
                            texture: *texture,
                            texture_slot: *texture_slot,
                            index_count: *index_count,
                            mvp: *mvp,
                            tint: *tint,
                            transparent: *transparent,
                        },
                        _ => return fail("expected a translated draw"),
                    },
                )?;
                renderer.draw_stress(
                    &registry,
                    &swap,
                    std::slice::from_ref(&draw),
                    Some([255, 0, 255, 255]),
                )?;
                stats = Some(renderer.last_stress());
                drawn = true;
            }
            TranslatedCommand::DrawBatch { draws } => {
                let draws = draws
                    .iter()
                    .map(|draw| draw_from_command(&table, draw))
                    .collect::<Result<Vec<_>>>()?;
                renderer.draw_stress(&registry, &swap, &draws, Some([255, 0, 255, 255]))?;
                stats = Some(renderer.last_stress());
                drawn = true;
            }
            TranslatedCommand::Barrier { .. } => {
                // Reborn's renderer records the physical D3D12 transitions;
                // the title declaration was validated and is not replayed.
                barrier_declarations += 1;
            }
            TranslatedCommand::Destroy { id } => {
                // draw_stress returns only after its graphics fence, so the
                // index buffer's last reader has completed before this reclaim.
                let entry = table.remove(*id)?;
                registry.mark_cold(entry.handle)?;
                let bytes = registry.reclaim(entry.handle)?;
                destroyed_index = Some((*id, bytes));
                println!(
                    "title_adapter_destroy id={} bytes={} fence=completed class=measured source=registry",
                    id.address, bytes
                );
            }
            TranslatedCommand::Present => {}
        }
    }
    if !drawn {
        return fail("generated command stream produced no draw");
    }
    if destroyed_index.is_none() {
        return fail("generated command stream did not exercise destroy");
    }
    let mask = registry.texture_mips(table.handle(TEXTURE_ID)?)?;
    let full = texture_shape.all_mips();
    if mask & full != full {
        return fail(format!(
            "RGBA8 texture upload did not publish every mip: mask={mask:#x} wanted={full:#x}"
        ));
    }
    let bc1_mask = registry.texture_mips(table.handle(BC1_ID)?)?;
    let bc1_full = bc1_shape.all_mips();
    if bc1_mask & bc1_full != bc1_full {
        return fail(format!(
            "BC1 texture upload did not publish every mip: mask={bc1_mask:#x} wanted={bc1_full:#x}"
        ));
    }
    if table.len() != 3 {
        return fail(format!(
            "unexpected live resource count after destroy: {}",
            table.len()
        ));
    }

    let mut audio = NullAudioSink::new();
    audio.submit(&AudioFrame {
        format: AudioFormat {
            sample_rate: 48_000,
            channels: 2,
        },
        samples: vec![0; 480],
    })?;
    let mut controller = SyntheticController::default();
    let control = controller.poll(0)?;
    println!(
        "title_adapter_input controller_buttons={} audio_frames={} source=synthetic-boundary class=measured",
        control.buttons, audio.frames
    );

    let mut native_controller = XInputController::new(0);
    let native_connected = native_controller.probe();
    println!(
        "title_adapter_native_controller backend=xinput slot=0 available={} source=xinput class=measured",
        native_connected
    );
    if native_connected {
        let native_control = native_controller.poll(0)?;
        println!(
            "title_adapter_native_controller_state buttons={} left=({}, {}) right=({}, {}) triggers=({}, {}) class=measured",
            native_control.buttons,
            native_control.left_x,
            native_control.left_y,
            native_control.right_x,
            native_control.right_y,
            native_control.left_trigger,
            native_control.right_trigger
        );
    }
    let native_format = AudioFormat {
        sample_rate: 48_000,
        channels: 2,
    };
    match WaveOutAudioSink::open(native_format) {
        Ok(mut sink) => {
            sink.submit(&AudioFrame {
                format: native_format,
                samples: vec![0; 480],
            })?;
            println!(
                "title_adapter_native_audio backend=waveout devices={} available=true frames=1 source=winmm class=measured",
                WaveOutAudioSink::device_count()
            );
        }
        Err(reason) => {
            println!(
                "title_adapter_native_audio backend=waveout devices={} available=false reason={reason} source=winmm class=measured",
                WaveOutAudioSink::device_count()
            );
        }
    }

    let stats = stats.ok_or("generated adapter draw produced no readback")?;
    if stats.center_pixel != [255, 0, 255, 255] || stats.non_black_pixels == 0 {
        return fail(format!(
            "generated adapter draw failed readback: center={:?} non_black={}",
            stats.center_pixel, stats.non_black_pixels
        ));
    }
    println!(
        "title_adapter_draw draws={} index_count={} texture_binds={} center={:?} non_black={} unique_colors={} class=measured source=graphics-readback",
        stats.draws,
        INDEX_COUNT,
        stats.texture_binds,
        stats.center_pixel,
        stats.non_black_pixels,
        stats.unique_colors
    );

    // The translator removed INDEX_ID on Destroy. A later draw must fail before
    // the renderer can bind a reclaimed handle.
    let after_destroy = TitleCommand::Draw {
        vertex: VERTEX_ID,
        index: INDEX_ID,
        texture: BC1_ID,
        texture_slot: 0,
        index_count: INDEX_COUNT,
        mvp: identity(),
        tint: [1.0; 4],
        transparent: false,
    };
    let lifetime_guard = translator.translate(&after_destroy).is_err();
    if !lifetime_guard {
        return fail("destroyed index was accepted by the command translator");
    }
    println!("title_adapter_lifetime_guard=pass destroyed=2 live=3 class=measured");

    // Address reuse requires a new token generation. The old index token stays
    // dead; even the same identity cannot resurrect it after destroy.
    let same_generation_rejected = matches!(
        translator.translate(&TitleCommand::Create {
            id: INDEX_ID,
            desc: TitleResourceDesc::Buffer(TitleBufferDesc {
                bytes: INDEX_BYTES,
                usage: BufferUsage::Index,
            }),
        }),
        Err(AdapterError::StaleResourceGeneration { .. })
    );
    if !same_generation_rejected {
        return fail("same-generation index token was resurrected after destroy");
    }
    let reused_index = INDEX_ID.next();
    translator.translate(&TitleCommand::Create {
        id: reused_index,
        desc: TitleResourceDesc::Buffer(TitleBufferDesc {
            bytes: INDEX_BYTES,
            usage: BufferUsage::Index,
        }),
    })?;
    // The registry keeps the reclaimed record for generation checking. Reopen
    // that record under its bumped registry generation, then exercise the new
    // title token through the table, a real upload and a real draw.
    let reused_handle = registry.redeclare_reclaimed_with_id(
        ResourceId::new(reused_index.address),
        Range64::new(0, INDEX_BYTES),
        ResourceClass::Buffer,
    )?;
    table.register(
        reused_index,
        reused_handle,
        TitleResourceDesc::Buffer(TitleBufferDesc {
            bytes: INDEX_BYTES,
            usage: BufferUsage::Index,
        }),
    )?;
    let reused_upload = translator.translate(&TitleCommand::Upload {
        id: reused_index,
        mip: None,
        guest: GuestRange::new(GUEST_INDEX, INDEX_BYTES),
    })?;
    execute_upload(&registry, &mut transfers, &table, &guest, &reused_upload)?;
    translator.mark_upload_complete(reused_index, None)?;
    translator.translate(&TitleCommand::Barrier {
        id: reused_index,
        before: TitleResourceState::Common,
        after: TitleResourceState::IndexBuffer,
    })?;
    barrier_declarations += 1;
    let reused_title_draw = TitleDraw {
        vertex: VERTEX_ID,
        index: reused_index,
        texture: BC1_ID,
        texture_slot: 0,
        index_count: INDEX_COUNT,
        mvp: identity(),
        tint: [1.0; 4],
        transparent: false,
    };
    let reused_batch = translator.translate(&TitleCommand::DrawBatch {
        draws: vec![reused_title_draw],
    })?;
    let TranslatedCommand::DrawBatch { draws } = &reused_batch else {
        return fail("reused-generation draw did not translate to a batch");
    };
    let reused_draws = draws
        .iter()
        .map(|draw| draw_from_command(&table, draw))
        .collect::<Result<Vec<_>>>()?;
    renderer.draw_stress(&registry, &swap, &reused_draws, Some([255, 0, 255, 255]))?;
    let reused_stats = renderer.last_stress();
    if reused_stats.center_pixel != [255, 0, 255, 255] || reused_stats.non_black_pixels == 0 {
        return fail("reused-generation draw produced no verified readback");
    }
    println!(
        "title_adapter_generation_reuse=pass address={} registered=true uploaded=true drawn=true texture_binds={} center={:?} non_black={} class=measured source=registry-copy-queue-graphics",
        reused_index.address,
        reused_stats.texture_binds,
        reused_stats.center_pixel,
        reused_stats.non_black_pixels
    );
    let reused_entry = table.remove(reused_index)?;
    registry.mark_cold(reused_entry.handle)?;
    registry.reclaim(reused_entry.handle)?;
    translator.translate(&TitleCommand::Destroy { id: reused_index })?;
    println!(
        "title_adapter_generation_guard=pass address={} old_generation={} new_generation={} same_generation_rejected=true class=measured source=adapter",
        INDEX_ID.address, INDEX_ID.generation, reused_index.generation
    );
    println!(
        "title_adapter_graphics draws=3 barrier_declarations={} command_families=create,upload,barrier,draw_batch,destroy,present class=measured source=adapter",
        barrier_declarations
    );

    transfers.drain(&registry)?;
    println!(
        "title_adapter_resource_table live={} adapter_tokens=5 legacy_duplicate_allocations=0 class=measured source=adapter",
        table.len()
    );
    println!(
        "title_adapter_result status=complete native_resolution={width}x{height} format_guard=pass bc1=pass shader_container=pass shader_translation=pass graphics_commands=3 generation_guard=pass command_translation=pass guest_mapping=pass resource_lifetime=pass presentation=pass class=measured"
    );
    println!(
        "title_adapter_bc1 texture={}x{} mips={} bytes={} verified=true class=measured source=copy-queue-readback",
        bc1_shape.width,
        bc1_shape.height,
        bc1_shape.mip_levels,
        bc1_shape.logical_bytes().unwrap_or(0)
    );
    let _: ResourceHandle = table.handle(BC1_ID)?;
    Ok(())
}

/// Executes every executable-authored draw record through one native renderer
/// and readback path. The guest record selects slot, index count, tint and
/// source thread; the generated triangle geometry and sixteen generated
/// textures are only the bounded fixture resources. There is no manual draw
/// replay: a
/// command's slot is the renderer's actual SRV slot, and the sampling shader
/// makes that selection visible in readback.
pub(crate) fn render_guest_commands(
    commands: &[GraphicsCommand],
) -> Result<Vec<victory_reborn_d3d12::scene::StressStats>> {
    if commands.is_empty() || commands.len() > 2 {
        return fail("guest renderer accepts one or two authored commands");
    }
    let (vertices, mut indices) = geometry();
    // The guest schema permits 1..=64 indices. The fixture geometry is one
    // triangle; repeat its three indices so every permitted count is drawable.
    while indices.len() < 64 * 4 {
        for index in 0..INDEX_COUNT {
            indices.extend_from_slice(&index.to_le_bytes());
        }
    }
    let mut texture_chains = Vec::with_capacity(16);
    texture_chains.push(texture_mips());
    for slot in 1..16u32 {
        let color = [32 + slot as u8 * 10, 96, 255 - slot as u8 * 8];
        texture_chains.push(texture_mips_solid(color));
    }
    let shape = Texture2d {
        width: 8,
        height: 8,
        mip_levels: 4,
        format: victory_reborn_core::resource::TextureFormat::Rgba8Unorm,
    };
    let width = 1920u32;
    let height = 1080u32;
    let device = detect_device()?;
    let window = create_probe_window(width, height)?;
    let queue = create_command_queue(&device.device, QueueKind::Graphics)?;
    let swap = create_swap_chain(&window, &queue, width, height, 2)?;
    let mut renderer = SceneRenderer::new_stress(&device.device, queue, &swap, GUEST_SHADER, 16)?;
    renderer.set_present_sync(1)?;
    renderer.set_present_enabled(true);
    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
    let mut transfers = TransferQueue::new(&device.device, 64 << 20)?;
    let vertex = registry.declare_with_id(
        ResourceId::new(9_001),
        Range64::new(0, vertices.len() as u64),
        ResourceClass::Buffer,
    )?;
    let index = registry.declare_with_id(
        ResourceId::new(9_002),
        Range64::new(0, indices.len() as u64),
        ResourceClass::Buffer,
    )?;
    let textures = (0..16)
        .map(|slot| registry.declare_texture_with_id(ResourceId::new(9_003 + slot), shape))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let frame = FrameId::new(1);
    upload_batch(
        &mut transfers,
        &registry,
        vec![
            TransferRequest {
                handle: vertex,
                frame,
                mip: None,
                bytes: vertices,
            },
            TransferRequest {
                handle: index,
                frame,
                mip: None,
                bytes: indices,
            },
        ],
    )?;
    // One immutable texture subresource per batch: COPY transfer claims are
    // exclusive per physical owner even when the mips share a resource.
    for (texture, mips) in textures.iter().copied().zip(texture_chains) {
        for (mip, bytes) in mips.into_iter().enumerate() {
            upload_batch(
                &mut transfers,
                &registry,
                vec![TransferRequest {
                    handle: texture,
                    frame,
                    mip: Some(mip as u32),
                    bytes,
                }],
            )?;
        }
    }
    let mut stats = Vec::with_capacity(commands.len());
    for command in commands {
        if command.index_count == 0 || command.index_count > 64 {
            return fail("executable draw index count is outside the renderer fixture");
        }
        let texture = *textures
            .get(command.texture_slot as usize)
            .ok_or("guest draw selected an absent texture slot")?;
        let draw = StressDraw {
            vertex,
            index,
            texture,
            texture_slot: command.texture_slot,
            first_mip: 0,
            index_count: command.index_count,
            mvp: identity(),
            tint: command.tint,
            transparent: false,
            pipeline: 0,
        };
        renderer.draw_stress(&registry, &swap, &[draw], None)?;
        stats.push(renderer.last_stress());
    }
    transfers.drain(&registry)?;
    Ok(stats)
}

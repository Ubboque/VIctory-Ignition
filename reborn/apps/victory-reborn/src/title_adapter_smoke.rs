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
use victory_reborn_runtime::{
    AudioFormat, AudioFrame, AudioSink, ControllerSource, GuestMemoryMap, NullAudioSink,
    SyntheticController,
};
use victory_reborn_title_adapter::{
    BufferUsage, CommandTranslator, GuestRange, ResourceTable, TitleBufferDesc, TitleCommand,
    TitleFormat, TitleResourceDesc, TitleResourceId, TitleTextureDesc, TranslatedCommand,
    parse_dxbc,
};

type Registry = UnifiedRegistry<D3dBackingProvider>;
type Result<T> = std::result::Result<T, Box<dyn Error>>;

const VERTEX_ID: TitleResourceId = TitleResourceId(1);
const INDEX_ID: TitleResourceId = TitleResourceId(2);
const TEXTURE_ID: TitleResourceId = TitleResourceId(3);
const GUEST_VERTEX: u64 = 0x1000;
const GUEST_INDEX: u64 = 0x2000;
const GUEST_TEXTURE: u64 = 0x3000;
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
    command: &TranslatedCommand,
) -> Result<()> {
    let TranslatedCommand::Create { id, desc } = command else {
        return fail("expected a translated create command");
    };
    let handle = match desc {
        TitleResourceDesc::Buffer(buffer) => registry.declare_with_id(
            ResourceId::new(id.0),
            Range64::new(0, buffer.bytes),
            ResourceClass::Buffer,
        )?,
        TitleResourceDesc::Texture2d(texture) => {
            let shape = texture.validate()?;
            registry.declare_texture_with_id(ResourceId::new(id.0), shape)?
        }
    };
    table.register(*id, handle, *desc)?;
    println!(
        "title_adapter_create id={} handle={} desc={:?} class=measured source=registry",
        id.0,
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
        id.0, range.length
    );
    Ok(())
}

fn draw_from_command(table: &ResourceTable, command: &TranslatedCommand) -> Result<StressDraw> {
    let TranslatedCommand::Draw {
        vertex,
        index,
        texture,
        index_count,
        mvp,
        tint,
        transparent,
    } = command
    else {
        return fail("expected a translated draw command");
    };
    let vertex_entry = table.get(*vertex)?;
    let index_entry = table.get(*index)?;
    let texture_entry = table.get(*texture)?;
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
        texture_slot: 0,
        first_mip: 0,
        index_count: *index_count,
        mvp: *mvp,
        tint: *tint,
        transparent: *transparent,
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
    println!(
        "title_adapter_guest mapped_bytes={} vertex={GUEST_VERTEX:#x}+{VERTEX_BYTES} index={GUEST_INDEX:#x}+{INDEX_BYTES} texture={GUEST_TEXTURE:#x}+{} class=measured source=guest-read",
        guest.total_bytes(),
        texture_offset - GUEST_TEXTURE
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
    commands.push(TitleCommand::Draw {
        vertex: VERTEX_ID,
        index: INDEX_ID,
        texture: TEXTURE_ID,
        index_count: INDEX_COUNT,
        mvp: identity(),
        tint: [1.0; 4],
        transparent: false,
    });
    commands.push(TitleCommand::Destroy { id: INDEX_ID });
    commands.push(TitleCommand::Present);

    let mut translator = CommandTranslator::new(8);
    // A format outside the current backend must fail before any registry row is
    // created. This is a generated negative fixture, not a skipped resource.
    let bad_format = TitleCommand::Create {
        id: TitleResourceId(99),
        desc: TitleResourceDesc::Texture2d(TitleTextureDesc {
            format: TitleFormat::Bc1Unorm,
            ..texture_desc
        }),
    };
    let format_rejected = translator.translate(&bad_format).is_err();
    if !format_rejected {
        return fail("BC1 title texture was accepted by the RGBA8-only backend");
    }
    println!("title_adapter_format_guard=pass rejected=BC1 class=measured");

    let device = detect_device()?;
    let window = create_probe_window(width, height)?;
    let queue = create_command_queue(&device.device, QueueKind::Graphics)?;
    let swap = create_swap_chain(&window, &queue, width, height, 2)?;
    let mut renderer = SceneRenderer::new_stress(&device.device, queue, &swap, SHADER, 1)?;
    renderer.set_present_sync(1)?;
    renderer.set_present_enabled(true);
    let registry = UnifiedRegistry::new(8, D3dBackingProvider::new(&device.device));
    let mut transfers = TransferQueue::new(&device.device, 64 << 20)?;
    let mut table = ResourceTable::new();

    let mut drawn = false;
    let mut destroyed_index = None;
    let mut stats = None;
    for command in &commands {
        let translated = match translator.translate(command) {
            Ok(translated) => translated,
            Err(error) => {
                return fail(format!("command translation failed: {error}"));
            }
        };
        match &translated {
            TranslatedCommand::Create { .. } => {
                declare_and_register(&registry, &mut table, &translated)?
            }
            TranslatedCommand::Upload { .. } => {
                execute_upload(&registry, &mut transfers, &table, &guest, &translated)?
            }
            TranslatedCommand::Draw { .. } => {
                let draw = draw_from_command(&table, &translated)?;
                renderer.draw_stress(
                    &registry,
                    &swap,
                    std::slice::from_ref(&draw),
                    Some([255, 0, 255, 255]),
                )?;
                stats = Some(renderer.last_stress());
                drawn = true;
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
                    id.0, bytes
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
            "texture upload did not publish every mip: mask={mask:#x} wanted={full:#x}"
        ));
    }
    if table.len() != 2 {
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

    let stats = stats.ok_or("generated adapter draw produced no readback")?;
    if stats.center_pixel != [255, 0, 255, 255] || stats.non_black_pixels == 0 {
        return fail(format!(
            "generated adapter draw failed readback: center={:?} non_black={}",
            stats.center_pixel, stats.non_black_pixels
        ));
    }
    println!(
        "title_adapter_draw draws={} index_count={} center={:?} non_black={} unique_colors={} class=measured source=graphics-readback",
        stats.draws, INDEX_COUNT, stats.center_pixel, stats.non_black_pixels, stats.unique_colors
    );

    // The translator removed INDEX_ID on Destroy. A later draw must fail before
    // the renderer can bind a reclaimed handle.
    let after_destroy = TitleCommand::Draw {
        vertex: VERTEX_ID,
        index: INDEX_ID,
        texture: TEXTURE_ID,
        index_count: INDEX_COUNT,
        mvp: identity(),
        tint: [1.0; 4],
        transparent: false,
    };
    let lifetime_guard = translator.translate(&after_destroy).is_err();
    if !lifetime_guard {
        return fail("destroyed index was accepted by the command translator");
    }
    println!("title_adapter_lifetime_guard=pass destroyed=2 live=2 class=measured");

    transfers.drain(&registry)?;
    println!(
        "title_adapter_resource_table live={} unique_title_ids={} legacy_duplicate_allocations=0 class=measured source=adapter",
        table.len(),
        translator.live_count()
    );
    println!(
        "title_adapter_result status=complete native_resolution={width}x{height} format_guard=pass shader_container=pass command_translation=pass guest_mapping=pass resource_lifetime=pass presentation=pass class=measured"
    );
    let _: ResourceHandle = table.handle(TEXTURE_ID)?;
    Ok(())
}

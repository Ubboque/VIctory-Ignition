use super::*;

#[derive(Default)]
struct Host {
    serials: Vec<u64>,
    green: Vec<u32>,
}
impl ExecutionHost for Host {
    fn submit_frame(
        &mut self,
        image: &crate::LoadedImage,
        args: [u64; 4],
        thread: u32,
    ) -> Result<u64, String> {
        assert_eq!(thread, 1);
        assert_eq!(&args[1..], &[48, 1, 0]);
        let serial = u64::from_le_bytes(image.read(args[0] + 8, 8).unwrap().try_into().unwrap());
        self.serials.push(serial);
        self.green.push(u32::from_le_bytes(
            image
                .read(crate::fixture::IMAGE_BASE + 0x3350 + 132, 4)
                .unwrap()
                .try_into()
                .unwrap(),
        ));
        Ok(serial)
    }
}

#[test]
fn live_calls_observe_guest_writes_before_execution_finishes_on_both_backends() {
    for cached in [false, true] {
        let mut machine =
            load_fixture(&crate::fixture::live_execution_fixture_bytes(), 10000).unwrap();
        if cached {
            machine.enable_block_backend();
        }
        let host = Rc::new(RefCell::new(Host::default()));
        machine.set_execution_host(host.clone());
        let report = machine.run().unwrap();
        assert_eq!(report.exit_code, 42);
        assert_eq!(host.borrow().serials, [1, 2]);
        assert_eq!(host.borrow().green, [1f32.to_bits(), 0.1f32.to_bits()]);
        assert!(report.graphics_commands.is_empty());
        assert_eq!(report.total_hle_calls, 2);
    }
}

#[test]
fn missing_live_host_is_a_precise_error_not_a_successful_hle_return() {
    let machine = load_fixture(&crate::fixture::live_execution_fixture_bytes(), 1000).unwrap();
    assert!(
        machine
            .run()
            .unwrap_err()
            .to_string()
            .contains("no live renderer session")
    );
}

#[test]
fn guest_tls_callbacks_run_in_order_before_entry_and_faults_stop_entry() {
    for cached in [false, true] {
        let mut machine = load_fixture(&crate::fixture::execution_fixture_bytes(), 1000).unwrap();
        if cached {
            machine.enable_block_backend();
        }
        let base = machine.runtime.image.image_base;
        let data = base + 0x3300;
        for (rva, value) in [(0x1180, 17u32), (0x11a0, 43u32)] {
            let mut code = vec![0xc7, 0x05];
            code.extend_from_slice(
                &((data as i64 - (base + rva + 10) as i64) as i32).to_le_bytes(),
            );
            code.extend_from_slice(&value.to_le_bytes());
            code.push(0xc3);
            machine.runtime.image.write(base + rva, &code).unwrap();
        }
        let mut entry = vec![0x8b, 0x05];
        entry.extend_from_slice(&((data as i64 - (base + 0x1006) as i64) as i32).to_le_bytes());
        entry.push(0xc3);
        machine.runtime.image.write(base + 0x1000, &entry).unwrap();
        machine.runtime.image.tls_callbacks = vec![base + 0x1180, base + 0x11a0];
        let report = machine.run().unwrap();
        assert_eq!(report.exit_code, 43);
        assert_eq!(report.tls_callbacks_run, 2);
    }
    let mut machine = load_fixture(&crate::fixture::execution_fixture_bytes(), 1000).unwrap();
    let address = machine.runtime.image.image_base + 0x1180;
    machine.runtime.image.write(address, &[0x0f, 0x0b]).unwrap();
    machine.runtime.image.tls_callbacks = vec![address];
    assert!(
        matches!(machine.run(),Err(ExecutionError::InvalidInstruction { address: a }) if a==address)
    );
}

#[test]
fn finite_waits_and_unknown_poll_handles_fail_without_running_another_thread() {
    let mut machine = load_fixture(&crate::fixture::execution_fixture_bytes(), 10000).unwrap();
    let image = &machine.runtime.image;
    let id = machine
        .runtime
        .start_thread(image.entry_va, image.stack_base, image.stack_size)
        .unwrap();
    let mut context = CpuContext {
        id: 1,
        stack_top: 0,
        registers: Registers {
            rcx: u64::from(id),
            rdx: 1,
            ..Default::default()
        },
    };
    assert!(
        machine
            .dispatch_hle(&mut context, HleFunction::WaitForSingleObject.id())
            .unwrap_err()
            .to_string()
            .contains("finite timeout")
    );
    assert_eq!(machine.steps, 0);
    context.registers.rcx = 999;
    context.registers.rdx = 0;
    assert!(matches!(
        machine.dispatch_hle(&mut context, HleFunction::WaitForSingleObject.id()),
        Err(ExecutionError::InvalidThreadHandle(999))
    ));
}

#[test]
fn long_running_hle_diagnostics_are_bounded_while_total_remains_exact() {
    let mut machine = load_fixture(&crate::fixture::execution_fixture_bytes(), 100000).unwrap();
    let mut context = CpuContext {
        id: 1,
        stack_top: 0,
        registers: Registers::default(),
    };
    for _ in 0..5000 {
        machine
            .dispatch_hle(&mut context, HleFunction::GetCurrentProcessId.id())
            .unwrap();
    }
    assert_eq!(machine.hle_calls.len(), 4096);
    assert_eq!(machine.total_hle_calls, 5000);
    assert!(machine.runtime.hle_calls().len() <= 4096);
}

#[test]
fn checked_crt_services_move_compare_fill_and_measure_guest_bytes() {
    let mut machine = load_fixture(&crate::fixture::execution_fixture_bytes(), 1000).unwrap();
    let base = machine.runtime.image.image_base + 0x3300;
    machine.runtime.image.write(base, b"hello\0").unwrap();
    assert_eq!(
        machine
            .guest_crt(HleFunction::Memcpy, [base + 32, base, 6, 0])
            .unwrap(),
        base + 32
    );
    assert_eq!(
        machine.runtime.image.read(base + 32, 6).unwrap(),
        b"hello\0"
    );
    assert_eq!(
        machine
            .guest_crt(HleFunction::Strlen, [base + 32, 0, 0, 0])
            .unwrap(),
        5
    );
    assert_eq!(
        machine
            .guest_crt(HleFunction::Memcmp, [base + 32, base, 6, 0])
            .unwrap(),
        0
    );
    machine
        .guest_crt(HleFunction::Memset, [base + 32, 0x141, 5, 0])
        .unwrap();
    assert_eq!(
        machine.runtime.image.read(base + 32, 6).unwrap(),
        b"AAAAA\0"
    );
    assert!(
        (machine
            .guest_crt(HleFunction::Memcmp, [base + 32, base, 6, 0])
            .unwrap() as u32 as i32)
            < 0
    );
    machine
        .guest_crt(HleFunction::Memmove, [base + 1, base, 5, 0])
        .unwrap();
    assert_eq!(machine.runtime.image.read(base, 6).unwrap(), b"hhello");
    let code = machine.runtime.image.entry_va;
    let before = machine.runtime.image.code_generation();
    machine
        .guest_crt(HleFunction::Memset, [code, 0x90, 1, 0])
        .unwrap();
    assert!(machine.runtime.image.code_generation() > before);
}

#[test]
fn crt_rejects_bad_ranges_overlap_and_unbounded_operations_without_false_success() {
    let mut machine = load_fixture(&crate::fixture::execution_fixture_bytes(), 1000).unwrap();
    let base = machine.runtime.image.image_base + 0x3300;
    assert!(
        machine
            .guest_crt(HleFunction::Memcpy, [base + 1, base, 5, 0])
            .is_err()
    );
    assert!(
        machine
            .guest_crt(HleFunction::Memcpy, [base, u64::MAX, 8, 0])
            .is_err()
    );
    assert!(
        machine
            .guest_crt(HleFunction::Memset, [base, 1, (16 << 20) + 1, 0])
            .is_err()
    );
    assert!(
        machine
            .guest_crt(HleFunction::Strlen, [u64::MAX, 0, 0, 0])
            .is_err()
    );
    assert_eq!(
        machine
            .guest_crt(HleFunction::Memcpy, [0, 0, 0, 0])
            .unwrap(),
        0
    );
    assert_eq!(
        machine
            .guest_crt(HleFunction::Memcmp, [0, 0, 0, 0])
            .unwrap(),
        0
    );
}

#[test]
fn closed_completed_thread_handles_cannot_be_waited_again() {
    let mut machine = load_fixture(&crate::fixture::execution_fixture_bytes(), 1000).unwrap();
    let image = &machine.runtime.image;
    let id = machine
        .runtime
        .start_thread(image.entry_va, image.stack_base, image.stack_size)
        .unwrap();
    machine.runtime.scheduler.activate(id).unwrap();
    machine.runtime.scheduler.exit(id).unwrap();
    machine.contexts.insert(
        id,
        CpuContext {
            id,
            stack_top: 0,
            registers: Registers::default(),
        },
    );
    let mut caller = CpuContext {
        id: 1,
        stack_top: 0,
        registers: Registers {
            rcx: u64::from(id),
            rdx: 0,
            ..Default::default()
        },
    };
    machine
        .dispatch_hle(&mut caller, HleFunction::WaitForSingleObject.id())
        .unwrap();
    machine
        .dispatch_hle(&mut caller, HleFunction::CloseHandle.id())
        .unwrap();
    assert!(matches!(
        machine.dispatch_hle(&mut caller, HleFunction::WaitForSingleObject.id()),
        Err(ExecutionError::InvalidThreadHandle(_))
    ));
}

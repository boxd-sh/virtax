use tonic::Code;
use virtax_machine::proto as machine;
use virtax_program::failure_detail;
use virtax_program::testing::{Running, unimplemented, unix};
use virtax_vmm::vmm_client::VmmClient;
use virtax_vmm::*;

fn a_machine() -> machine::Machine {
    machine::Machine {
        id: "one".into(),
        cpus: 1,
        memory: 256 << 20,
        most: Some(machine::Most {
            cpus: 1,
            memory: 256 << 20,
        }),
        blocks: vec![machine::Block {
            name: "root".into(),
            volume: "root".into(),
        }],
        boot: Some(machine::Boot {
            by: machine::boot::By::Kernel.into(),
            block: "root".into(),
        }),
        nets: vec![machine::Net {
            name: "eth0".into(),
            address: "10.0.0.2".into(),
        }],
    }
}

fn its_fittings() -> Fittings {
    Fittings {
        boot: Some(fittings::Boot::Kernel(KernelBoot {
            kernel: "/nowhere/kernel".into(),
            command_line: "console=ttyS0".into(),
            initramfs: None,
        })),
        taps: vec![Tap {
            net: "eth0".into(),
            tap: "virtax-tap0".into(),
            largest: None,
        }],
        memory: None,
        assets: None,
        files: vec![File {
            block: "root".into(),
            file: "/nowhere/root".into(),
        }],
        state: None,
    }
}

fn failed<T: std::fmt::Debug>(answer: Result<T, tonic::Status>, code: Code) -> tonic::Status {
    match answer {
        Err(status) => {
            assert_eq!(status.code(), code, "{status:?}");
            status
        }
        Ok(answer) => panic!("expected {code:?}, got {answer:?}"),
    }
}

#[tokio::test]
async fn answers_orders_by_what_it_holds_and_stops() {
    let directory = tempfile::tempdir().unwrap();
    let orders = directory.path().join("vmm.sock");
    let blocks = directory.path().join("blocks.sock");
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-vmm"),
        &[
            "--orders",
            orders.to_str().unwrap(),
            "--storage",
            blocks.to_str().unwrap(),
        ],
    );
    let mut vmm = VmmClient::new(unix(&mut running, &orders).await);

    let holding = vmm
        .holding(HoldingRequest::default())
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        holding.holding,
        Some(holding_answer::Holding::Spare(Spare {}))
    );
    let mut changes = vmm
        .changes(ChangesRequest::default())
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        changes.message().await.unwrap().unwrap().holding,
        Some(changes_answer::Holding::Spare(Spare {}))
    );
    let unoccupied = failed(
        vmm.start(StartRequest::default()).await,
        Code::FailedPrecondition,
    );
    assert!(failure_detail::<Unoccupied>(&unoccupied, "virtax.vmm.Unoccupied").is_some());
    failed(
        vmm.stop(StopRequest::default()).await,
        Code::FailedPrecondition,
    );
    failed(
        vmm.pause(PauseRequest::default()).await,
        Code::FailedPrecondition,
    );
    failed(
        vmm.resume(ResumeRequest::default()).await,
        Code::FailedPrecondition,
    );
    failed(
        vmm.save(SaveRequest::default()).await,
        Code::FailedPrecondition,
    );
    unimplemented(vmm.resize(ResizeRequest::default()).await);
    unimplemented(vmm.plug(PlugRequest::default()).await);
    unimplemented(vmm.unplug(UnplugRequest::default()).await);

    let mut no_boot_block = a_machine();
    no_boot_block.boot.as_mut().unwrap().block = "other".into();
    let status = failed(
        vmm.take(TakeRequest {
            machine: Some(no_boot_block),
            fittings: Some(its_fittings()),
        })
        .await,
        Code::InvalidArgument,
    );
    let detail: machine::NoBootBlock =
        failure_detail(&status, "virtax.machine.NoBootBlock").unwrap();
    assert_eq!(detail.block, "other");

    let mut tapless = its_fittings();
    tapless.taps.clear();
    let status = failed(
        vmm.take(TakeRequest {
            machine: Some(a_machine()),
            fittings: Some(tapless),
        })
        .await,
        Code::InvalidArgument,
    );
    let detail: machine::NoTap = failure_detail(&status, "virtax.machine.NoTap").unwrap();
    assert_eq!(detail.net, "eth0");

    let mut firmware = its_fittings();
    firmware.boot = Some(fittings::Boot::Firmware(FirmwareBoot {
        firmware: "/nowhere/firmware".into(),
    }));
    let status = failed(
        vmm.take(TakeRequest {
            machine: Some(a_machine()),
            fittings: Some(firmware),
        })
        .await,
        Code::InvalidArgument,
    );
    assert!(
        failure_detail::<machine::WrongFittings>(&status, "virtax.machine.WrongFittings").is_some()
    );

    let mut fileless = its_fittings();
    fileless.files.clear();
    let busy = vmm
        .take(TakeRequest {
            machine: Some(a_machine()),
            fittings: Some(fileless),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(busy.phase(), machine::Phase::Stopped);
    assert_eq!(busy.holding, Some(a_machine()));
    match changes.message().await.unwrap().unwrap().holding {
        Some(changes_answer::Holding::Busy(changed)) => assert_eq!(changed, busy),
        other => panic!("expected the machine, got {other:?}"),
    }
    let status = failed(
        vmm.take(TakeRequest {
            machine: Some(a_machine()),
            fittings: Some(its_fittings()),
        })
        .await,
        Code::FailedPrecondition,
    );
    assert!(failure_detail::<Occupied>(&status, "virtax.vmm.Occupied").is_some());
    let status = failed(
        vmm.pause(PauseRequest::default()).await,
        Code::FailedPrecondition,
    );
    let detail: machine::WrongPhase = failure_detail(&status, "virtax.machine.WrongPhase").unwrap();
    assert_eq!(detail.phase(), machine::Phase::Stopped);
    failed(
        vmm.stop(StopRequest::default()).await,
        Code::FailedPrecondition,
    );
    failed(
        vmm.save(SaveRequest::default()).await,
        Code::FailedPrecondition,
    );
    let status = failed(vmm.start(StartRequest::default()).await, Code::Unavailable);
    let detail: machine::CannotStart =
        failure_detail(&status, "virtax.machine.CannotStart").unwrap();
    assert!(!detail.why.is_empty());
    let holding = vmm
        .holding(HoldingRequest::default())
        .await
        .unwrap()
        .into_inner();
    match holding.holding {
        Some(holding_answer::Holding::Busy(busy)) => {
            assert_eq!(busy.phase(), machine::Phase::Stopped);
        }
        other => panic!("expected the machine, got {other:?}"),
    }

    drop(changes);
    drop(vmm);
    assert!(running.stop().await.success());
    assert!(!orders.exists());
}

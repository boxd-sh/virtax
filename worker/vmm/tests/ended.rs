//! How a machine's command ended, asked of its init through its vmm as the
//! worker asks (initService.ended): a command that exits 3 under the stop
//! policy is told as its first end, code 3, after which the machine goes
//! off; the machine is held while the end is not heard, and goes off once
//! an ask past the end has come, without waiting the hold out.

use std::time::{Duration, Instant};

use prost::Message;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Channel;
use virtax_init_proto::init;
use virtax_machine::proto as machine;
use virtax_program::testing::{Running, unix};
use virtax_vmm::vmm_client::VmmClient;
use virtax_vmm::*;

const PATIENCE: Duration = Duration::from_secs(60);
/// What init holds a machine going off for, at most.
const HOLD: Duration = Duration::from_secs(5);

fn wanted(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn optional(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// One call to init through the vmm, with one message each way, as the
/// worker makes it.
async fn one<A: Message + Default>(
    vmm: &mut VmmClient<Channel>,
    method: &str,
    request: &impl Message,
) -> Result<A, tonic::Status> {
    let said = CallRequest {
        method: method.to_owned(),
        said: Some(Characters {
            bytes: request.encode_to_vec(),
        }),
    };
    let mut answers = vmm.call(tokio_stream::iter([said])).await?.into_inner();
    let answer = answers
        .message()
        .await?
        .ok_or_else(|| tonic::Status::internal("init answered nothing"))?;
    Ok(A::decode(answer.bytes.as_slice()).expect("an answer decodes"))
}

async fn phase(vmm: &mut VmmClient<Channel>) -> machine::Phase {
    match vmm
        .holding(HoldingRequest::default())
        .await
        .expect("the vmm answers")
        .into_inner()
        .holding
    {
        Some(holding_answer::Holding::Busy(busy)) => busy.phase(),
        other => panic!("expected the machine, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "boots a machine with init from its assets: needs KVM, VIRTAX_TRY_KERNEL, VIRTAX_TRY_BOOT, VIRTAX_TRY_ASSETS, VIRTAX_TRY_LIBRARY and VIRTAX_TRY_WORK"]
async fn a_command_that_exits_3_is_told_and_its_machine_goes_off_once_the_end_is_heard() {
    let program =
        optional("VIRTAX_TRY_VMM").unwrap_or_else(|| env!("CARGO_BIN_EXE_virtax-vmm").into());
    let library = wanted("VIRTAX_TRY_LIBRARY");
    let orders = std::path::Path::new(&wanted("VIRTAX_TRY_WORK")).join("virtax-ended-vmm.sock");
    let mut running = Running::start(&program, &["--orders", orders.to_str().expect("UTF-8")]);
    let mut vmm = VmmClient::new(unix(&mut running, &orders).await);
    let (_typing, typed_in) = tokio::sync::mpsc::channel(1);
    let mut console = vmm
        .console(ReceiverStream::new(typed_in))
        .await
        .expect("the console opens")
        .into_inner();
    tokio::spawn(async move {
        while let Ok(Some(characters)) = console.message().await {
            print!("{}", String::from_utf8_lossy(&characters.bytes));
        }
    });
    let memory = 1u64 << 30;
    vmm.take(TakeRequest {
        machine: Some(machine::Machine {
            id: "virtax-ended".into(),
            cpus: 1,
            memory,
            most: Some(machine::Most { cpus: 1, memory }),
            blocks: vec![machine::Block {
                name: "boot".into(),
                volume: "boot".into(),
            }],
            boot: Some(machine::Boot {
                by: machine::boot::By::Kernel.into(),
                block: "boot".into(),
            }),
            nets: Vec::new(),
        }),
        fittings: Some(Fittings {
            interrupt_controller: virtax_vmm::proto::saved::InterruptController::GicV3.into(),
            seen: None,
            boot: Some(fittings::Boot::Kernel(KernelBoot {
                kernel: wanted("VIRTAX_TRY_KERNEL"),
                command_line: format!(
                    "console=ttyS0 panic=-1 root=/dev/pmem0 rootfstype=erofs rootflags=dax ro init=/init/root -- --library {library}"
                ),
                initramfs: None,
            })),
            taps: Vec::new(),
            memory: None,
            assets: Some(Assets {
                from: vec![wanted("VIRTAX_TRY_ASSETS")],
            }),
            files: vec![File {
                block: "boot".into(),
                file: wanted("VIRTAX_TRY_BOOT"),
            }],
            state: None,
        }),
    })
    .await
    .expect("the vmm takes the machine");
    vmm.start(StartRequest { paused: None })
        .await
        .expect("the machine starts");
    let started = Instant::now();
    loop {
        let which = tokio::time::timeout(
            Duration::from_secs(5),
            one::<init::WhichAnswer>(&mut vmm, "/virtax.init.Root/Which", &init::WhichRequest {}),
        )
        .await;
        match which {
            Ok(Ok(which)) => {
                assert_eq!(which.library, library);
                break;
            }
            _ => {
                assert!(started.elapsed() < PATIENCE, "init never answered");
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    }

    // The worker's ask, open before the command ends.
    let asking = {
        let mut vmm = vmm.clone();
        tokio::spawn(async move {
            one::<init::EndedAnswer>(
                &mut vmm,
                "/virtax.init.Init/Ended",
                &init::EndedRequest { after: 0 },
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    one::<init::BeginAnswer>(
        &mut vmm,
        "/virtax.init.Init/Begin",
        &init::BeginRequest {
            run: Some(init::Run {
                command: vec!["/bin/sh".into(), "-c".into(), "sleep 1; exit 3".into()],
                when_it_ends: init::WhenItEnds::Stop.into(),
                ..Default::default()
            }),
            machine: "virtax-ended".into(),
            ..Default::default()
        },
    )
    .await
    .expect("the machine begins");
    let answer = tokio::time::timeout(PATIENCE, asking)
        .await
        .expect("the end is told within the patience")
        .expect("the ask runs")
        .expect("init answers");
    let end = answer.end.expect("an end is told");
    let told = Instant::now();
    println!("virtax-try: init told {end:?}");
    assert_eq!(end.number, 1);
    assert_eq!(end.how, Some(init::end::How::Code(3)));
    assert!(end.goes_off, "the machine goes off after it");

    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        phase(&mut vmm).await,
        machine::Phase::Running,
        "held while the end is not heard"
    );
    let heard = {
        let mut vmm = vmm.clone();
        tokio::spawn(async move {
            one::<init::EndedAnswer>(
                &mut vmm,
                "/virtax.init.Init/Ended",
                &init::EndedRequest { after: 1 },
            )
            .await
        })
    };
    let off = loop {
        let now = phase(&mut vmm).await;
        if now != machine::Phase::Running {
            break now;
        }
        assert!(
            told.elapsed() < HOLD + Duration::from_secs(10),
            "the machine never went off"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let took = told.elapsed();
    heard.abort();
    println!("virtax-try: the machine is {off:?} {took:?} after the end was told");
    assert!(
        took < HOLD,
        "it went off once the end was heard, not after the hold: {took:?}"
    );
    drop(running);
}

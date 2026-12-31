//! A network, an image, a data disk, and a machine that runs nginx with a variable and the data disk mounted: made,
//! waited on until it runs, then removed again with everything it used.

use std::error::Error;

use virtax::{Arrival, Block, Bytes, Client, Most, Net, RemoveDisks, Size, WhenItEnds};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let client = Client::from_env().await?;

    let network = client.networks().create().name("example network").await?;
    let boot = client
        .disks()
        .from_image("docker.io/library/nginx:1.29")
        .name("example boot")
        .await?;
    let boot = client.disk(&boot).ready().await?;
    let data = client
        .disks()
        .create(Bytes::gib(1))
        .name("example data")
        .await?;
    client.disk(&data).ready().await?;

    let arrival = client
        .machines()
        .create_oci(&boot.id, Size::default())
        .most(Most::new().cpus(4).memory(Bytes::gib(4)))
        .name("example")
        .label("made-by", "virtax-example")
        .env("NGINX_ENTRYPOINT_QUIET_LOGS", "1")
        .when_it_ends(WhenItEnds::RestartOnFailure)
        .block(Block::new("data", &data.id).mount_at("/data"))
        .net(Net::new("main", &network.id))
        .wait()
        .await?;
    let machine = arrival.machine().clone();
    match arrival {
        Arrival::Arrived(machine) => println!(
            "{} runs on {} at {}",
            machine.id,
            machine.on.map(String::from).unwrap_or_default(),
            machine
                .shape
                .nets()
                .filter_map(|net| net.address.clone())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Arrival::CalledOff { why, .. } => println!("its start was called off: {why}"),
        Arrival::Overtaken(machine) => println!("someone wanted it {} meanwhile", machine.wanted),
    }

    // Removed once it has stopped: while it stops, it refuses to be removed.
    match client.machine(&machine).stop().force().wait().await? {
        Arrival::Arrived(_) => {}
        other => return Err(format!("the machine did not stop: {other:?}").into()),
    }
    client
        .machine(&machine)
        .remove()
        .disks(RemoveDisks::All)
        .await?;
    client.network(&network).remove().await?;
    Ok(())
}

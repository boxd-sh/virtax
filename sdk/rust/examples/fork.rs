//! Fork a running machine: take a point of it, wait for it and copy its boot disk, and make a machine that carries on
//! from the point, on a network of its own.

use std::error::Error;

use virtax::{Arrival, Client, Net, Size};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let client = Client::from_env().await?;

    let network = client.networks().create().name("example network").await?;
    let boot = client
        .disks()
        .from_image("docker.io/library/nginx:1.29")
        .await?;
    client.disk(&boot.id).ready().await?;
    // It is captured once it runs: a machine on its way refuses it.
    let source = match client
        .machines()
        .create_oci(&boot.id, Size::default())
        .name("source")
        .net(Net::new("main", &network.id))
        .wait()
        .await?
    {
        Arrival::Arrived(machine) => machine,
        other => return Err(format!("the machine did not start: {other:?}").into()),
    };

    let point = client
        .machine(&source.id)
        .capture()
        .name("fork of source")
        .await?;
    let copy = client.point(&point.id).boot_disk().await?;

    let fork = match client
        .machines()
        .create_from_point(&point.id, &copy.id)
        .name("fork of source")
        .net(Net::new("main", &network.id))
        .wait()
        .await?
    {
        Arrival::Arrived(fork) => fork,
        other => return Err(format!("the fork did not start: {other:?}").into()),
    };
    let on = fork.on.map(String::from).unwrap_or_default();
    println!("{} carries on from {} on {on}", fork.id, point.id);

    for machine in [&fork.id, &source.id] {
        // Removed once it has stopped: while it stops, it refuses to be removed.
        match client.machine(machine).stop().force().wait().await? {
            Arrival::Arrived(_) => {}
            other => return Err(format!("the machine did not stop: {other:?}").into()),
        }
        client.machine(machine).remove().await?;
    }
    client.point(&point.id).remove().await?;
    client.disk(&copy.id).remove().await?;
    client.disk(&boot.id).remove().await?;
    client.network(&network.id).remove().await?;
    Ok(())
}

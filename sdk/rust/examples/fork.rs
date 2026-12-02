//! Fork a running machine: take a point of it, copy the point's boot disk, and make a machine that carries on from the
//! point, on a network of its own.

use std::error::Error;

use virtax::{Api, ApiKey, Arrival, Bytes, Client, Net, Size};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let api: Api = std::env::var("VIRTAX_API")?.parse()?;
    let key: ApiKey = std::env::var("VIRTAX_API_KEY")?.parse()?;
    let client = Client::connect(&api, key).await?;

    let network = client.networks().create().name("example network").await?;
    let boot = client
        .disks()
        .from_image("docker.io/library/nginx:1.29")
        .await?;
    client.disk(&boot.id).ready().await?;
    let source = client
        .machines()
        .create_oci(&boot.id, Size::new(1, Bytes::gib(1)))
        .name("source")
        .net(Net::new("main", &network.id))
        .wait()
        .await?
        .machine()
        .clone();

    let point = client
        .machine(&source.id)
        .capture()
        .name("fork of source")
        .await?;
    let frozen = point.disk("boot").ok_or("the point has no boot disk")?;
    let copy = client.disk(frozen).copy().name("fork root").await?;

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
        client.machine(machine).stop().force().wait().await?;
        client.machine(machine).remove().await?;
    }
    client.point(&point.id).remove().await?;
    client.disk(&copy.id).remove().await?;
    client.disk(&boot.id).remove().await?;
    client.network(&network.id).remove().await?;
    Ok(())
}

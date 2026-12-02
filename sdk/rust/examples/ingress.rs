//! A machine reached from the outside: a public port in a range for ports, and a host by name with a certificate from
//! the cluster's default issuer. Everything it makes is removed again at the end.

use std::error::Error;

use virtax::{Api, ApiKey, Bytes, Client, HostTarget, Net, PortProtocol, RangeUse, Size, Target};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let api: Api = std::env::var("VIRTAX_API")?.parse()?;
    let key: ApiKey = std::env::var("VIRTAX_API_KEY")?.parse()?;
    let client = Client::connect(&api, key).await?;

    let ranges = client.ranges().list().await?;
    let for_ports = ranges
        .iter()
        .find(|range| range.used_for == RangeUse::Ports)
        .ok_or("the cluster has no range for ports")?;

    let network = client.networks().create().name("example network").await?;
    let boot = client
        .disks()
        .from_image("docker.io/library/nginx:1.29")
        .await?;
    client.disk(&boot.id).ready().await?;
    let machine = client
        .machines()
        .create_oci(&boot.id, Size::new(1, Bytes::gib(1)))
        .name("reached")
        .net(Net::new("main", &network.id))
        .wait()
        .await?
        .machine()
        .clone();

    let port = client
        .ports()
        .allocate(&for_ports.name, PortProtocol::Tcp)
        .to(Target::new(&machine.id, "main", 80))
        .name("example port")
        .await?;
    println!(
        "http://{}:{} reaches {}",
        port.address, port.port, machine.id
    );

    if let Ok(hostname) = std::env::var("VIRTAX_EXAMPLE_HOSTNAME") {
        let host = client
            .hosts()
            .create(hostname, HostTarget::new(&machine.id, 80))
            .await?;
        let ready = client.host(&host.id).ready().await?;
        println!("https://{} is ready: {}", ready.hostname, ready.ready);
        client.host(&host.id).remove().await?;
    }

    client.port(&port.id).release().await?;
    client.machine(&machine.id).stop().force().wait().await?;
    client.machine(&machine.id).remove().await?;
    client.disk(&boot.id).remove().await?;
    client.network(&network.id).remove().await?;
    Ok(())
}

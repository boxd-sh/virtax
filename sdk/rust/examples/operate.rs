//! Operate a running machine: grow it, give it a scratch disk and take it away again, and move it to another worker
//! while watching it change.

use std::error::Error;

use virtax::{Api, ApiKey, Arrival, Bytes, Client, Most, Net, Size};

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
    let machine = client
        .machines()
        .create_oci(&boot.id, Size::new(1, Bytes::gib(1)))
        .most(Most::new().cpus(5).memory(Bytes::gib(9)))
        .name("operated")
        .net(Net::new("main", &network.id))
        .wait()
        .await?
        .machine()
        .clone();
    let operated = client.machine(&machine.id);

    operated.add_cpus(4).await?;
    let grown = operated.add_memory(Bytes::gib(8)).await?;
    println!("{} processors, {}", grown.shape.cpus, grown.shape.memory);

    let scratch = client.disks().create(Bytes::gib(5)).name("scratch").await?;
    client.disk(&scratch.id).ready().await?;
    let with_scratch = operated.add_block(&scratch.id).mount_at("/scratch").await?;
    let name = with_scratch
        .shape
        .blocks()
        .find(|block| block.disk == scratch.id)
        .map(|block| block.name.clone())
        .ok_or("the scratch disk is not on the machine")?;
    operated.unplug(&name).await?;
    client.disk(&scratch.id).remove().await?;

    let mut changes = operated.watch();
    let watching = tokio::spawn(async move {
        while let Some(Ok(now)) = changes.next().await {
            let on = now
                .on
                .map(String::from)
                .unwrap_or_else(|| "no worker".into());
            let moving = now
                .moving
                .map(|to| format!(", moving to {to}"))
                .unwrap_or_default();
            println!("{} on {on}{moving}", now.phase);
        }
    });
    match operated.move_().wait().await? {
        Arrival::Arrived(now) => {
            println!("moved to {}", now.on.map(String::from).unwrap_or_default())
        }
        Arrival::CalledOff { why, .. } => println!("the move was called off: {why}"),
        Arrival::Overtaken(now) => println!("someone wanted it {} meanwhile", now.wanted),
    }

    operated.stop().force().wait().await?;
    operated.remove().await?;
    watching.await?;
    client.disk(&boot.id).remove().await?;
    client.network(&network.id).remove().await?;
    Ok(())
}

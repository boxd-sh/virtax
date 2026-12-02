//! Hibernate a machine, take a point of it while it sleeps, and wake it again, saying what happened when a step could
//! not be done.

use std::error::Error;
use std::time::Duration;

use virtax::{Api, ApiKey, Arrival, Bytes, Client, Error as Failed, Exhausted, Net, Size};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let api: Api = std::env::var("VIRTAX_API")?.parse()?;
    let key: ApiKey = std::env::var("VIRTAX_API_KEY")?.parse()?;
    let client = Client::connect(&api, key).await?;

    let network = client.networks().create().name("example network").await?;
    let boot = client
        .disks()
        .from_image("docker.io/library/redis:8")
        .await?;
    client.disk(&boot.id).ready().await?;
    let machine = client
        .machines()
        .create_oci(&boot.id, Size::new(1, Bytes::gib(1)))
        .name("sleeper")
        .net(Net::new("main", &network.id))
        .wait()
        .await?
        .machine()
        .clone();
    let sleeper = client.machine(&machine.id);

    match sleeper.hibernate().wait().await? {
        Arrival::Arrived(_) => println!("{} sleeps, using no worker", machine.id),
        Arrival::CalledOff { why, .. } => println!("it runs on, because {why}"),
        Arrival::Overtaken(now) => println!("someone wanted it {} meanwhile", now.wanted),
    }

    let point = sleeper.capture().name("taken while asleep").await?;
    println!("point {} of {}", point.id, point.of);

    match tokio::time::timeout(Duration::from_secs(300), sleeper.wake().wait()).await? {
        Ok(Arrival::Arrived(now)) => {
            println!("awake on {}", now.on.map(String::from).unwrap_or_default())
        }
        Ok(other) => println!("not woken: {other:?}"),
        Err(Failed::Exhausted(Exhausted::NoRoom)) => println!("no worker has room for it now"),
        Err(other) => return Err(other.into()),
    }

    sleeper.stop().force().wait().await?;
    sleeper.remove().await?;
    client.point(&point.id).remove().await?;
    client.disk(&boot.id).remove().await?;
    client.network(&network.id).remove().await?;
    Ok(())
}

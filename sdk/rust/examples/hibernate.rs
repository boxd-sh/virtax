//! Hibernate a machine, take a point of it while it sleeps, and wake it again, saying what happened when a step could
//! not be done.

use std::error::Error;
use std::time::Duration;

use virtax::{Arrival, Client, Error as Failed, Exhausted, Net, Size};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let client = Client::from_env().await?;

    let network = client.networks().create().name("example network").await?;
    let boot = client
        .disks()
        .from_image("docker.io/library/redis:8")
        .await?;
    client.disk(&boot).ready().await?;
    // It is hibernated once it runs: a machine on its way refuses it.
    let machine = match client
        .machines()
        .create_oci(&boot.id, Size::default())
        .name("sleeper")
        .net(Net::new("main", &network.id))
        .wait()
        .await?
    {
        Arrival::Arrived(machine) => machine,
        other => return Err(format!("the machine did not start: {other:?}").into()),
    };
    let sleeper = client.machine(&machine);

    match sleeper.hibernate().wait().await? {
        Arrival::Arrived(_) => println!("{} sleeps, using no worker", machine.id),
        Arrival::CalledOff { why, .. } => return Err(format!("it runs on, because {why}").into()),
        Arrival::Overtaken(now) => {
            return Err(format!("someone wanted it {} meanwhile", now.wanted).into());
        }
    }

    let point = sleeper.capture().name("taken while asleep").await?;
    println!("point {} of {}", point.id, point.of);

    match tokio::time::timeout(Duration::from_secs(300), sleeper.wake().wait()).await? {
        Ok(Arrival::Arrived(now)) => {
            println!("awake on {}", now.on.map(String::from).unwrap_or_default())
        }
        Ok(other) => println!("not woken: {other:?}"),
        Err(Failed::Exhausted(Exhausted::NoRoom { why, .. })) => match why {
            Some(why) => println!("no worker has room for it now: {why}"),
            None => println!("no worker has room for it now"),
        },
        Err(other) => return Err(other.into()),
    }

    // Removed once it has stopped: while it stops, it refuses to be removed.
    match sleeper.stop().force().wait().await? {
        Arrival::Arrived(_) => {}
        other => return Err(format!("the machine did not stop: {other:?}").into()),
    }
    sleeper.remove().await?;
    client.point(&point).remove().await?;
    client.disk(&boot).remove().await?;
    client.network(&network).remove().await?;
    Ok(())
}

//! Ids keep the kind of thing they name: a disk's id is never taken for a machine's. They print and parse as the
//! cluster's own ids, so they can be saved and read back.

use std::error::Error;

use virtax::{Api, ApiKey, Client, Error as Failed, MachineId, Missing};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let api: Api = std::env::var("VIRTAX_API")?.parse()?;
    let key: ApiKey = std::env::var("VIRTAX_API_KEY")?.parse()?;
    let client = Client::connect(&api, key).await?;

    for machine in client.machines().list().await? {
        let saved: String = machine.id.to_string();
        let read: MachineId = saved.parse()?;
        assert_eq!(read, machine.id);
        println!("{read}\t{}\t{}", machine.phase, machine.name);
    }

    match client.machines().get("mch_that_never_was").await {
        Err(Failed::Missing(Missing::NoSuchMachine { machine })) => {
            println!("{machine}: no such machine")
        }
        Ok(machine) => println!("found {}", machine.id),
        Err(other) => return Err(other.into()),
    }
    Ok(())
}

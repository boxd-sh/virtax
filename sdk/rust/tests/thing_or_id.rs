#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use fake::{Fake, placed};
use virtax::{
    Certificate, CertificateId, CredentialId, Disk, DiskId, Host, HostId, Machine, MachineId,
    Network, NetworkId, Point, PointId, PortId, PublicPort, RegistryCredential, SecretStore,
    StoreId, Zone, ZoneId,
};
use virtax_client::api::{machine as m, point as p};
use virtax_machine::proto as model;

fn taken_for<Id, Thing>()
where
    for<'a> &'a Thing: Into<Id>,
{
}

#[test]
fn every_thing_with_an_id_stands_for_its_id() {
    taken_for::<MachineId, Machine>();
    taken_for::<DiskId, Disk>();
    taken_for::<NetworkId, Network>();
    taken_for::<PointId, Point>();
    taken_for::<StoreId, SecretStore>();
    taken_for::<CredentialId, RegistryCredential>();
    taken_for::<PortId, PublicPort>();
    taken_for::<HostId, Host>();
    taken_for::<ZoneId, Zone>();
    taken_for::<CertificateId, Certificate>();
}

#[tokio::test]
async fn a_machine_is_looked_up_and_a_list_narrowed_by_the_machine_itself() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    let machine = client.machines().get("mch_1").await.unwrap();
    assert_eq!(
        client.machines().get(&machine).await.unwrap().id,
        machine.id
    );
    client.points().list().of(&machine).await.unwrap();
    let gets = fake.asked::<m::GetRequest>("Machine.Get");
    assert_eq!(gets[1].machine, "mch_1");
    let [listed] = fake
        .asked::<p::ListRequest>("Point.List")
        .try_into()
        .unwrap();
    assert_eq!(listed.of.as_deref(), Some("mch_1"));
}

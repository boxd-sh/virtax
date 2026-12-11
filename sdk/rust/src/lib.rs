#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod certificates;
mod client;
mod cluster;
mod disk;
pub mod error;
mod hosts;
mod ids;
#[cfg(feature = "serde")]
mod json;
mod machine;
mod machines;
mod network;
mod point;
mod ports;
mod registry;
mod secrets;
mod units;
mod wait;
mod wire;
mod words;
mod zones;

pub use certificates::{
    AcmeIssuer, CaIssuer, Certificate, CertificateHandle, CertificateSource, CertificateState,
    Certificates, Challenge, GivenCertificate, IssueCertificate, Issuer, IssuerFound, IssuerList,
    Issuers, ListCertificates, UpdateCertificate,
};
pub use client::{Api, ApiKey, Client, Connecting, InvalidApi, NotASecret, Proof, SessionToken};
pub use cluster::{Applies, Raise, Version, Waiting};
pub use disk::{
    CopyDisk, CreateDisk, Disk, DiskHandle, DiskState, Disks, FromImage, FromUrl, ImageSays,
    ListDisks, Password, ReadyDisk, UpdateDisk,
};
pub use error::{
    AskedPort, Class, Conflict, Error, Exhausted, Forbidden, Given, Invalid, Limited, Missing,
    RulePart, Transport, Unavailable, Unready,
};
pub use hosts::{
    CertificateChoice, CreateHost, Host, HostDns, HostHandle, HostMode, HostTarget, Hosts,
    ListHosts, UpdateHost,
};
pub use ids::{
    CertificateId, CredentialId, DiskId, HostId, IssuerName, MachineId, NetworkId, NodeName,
    PointId, PortId, RangeName, StoreId, ZoneId,
};
pub use machine::{
    Action, Block, CalledOff, Device, Doing, Egress, Ended, EnvValue, Environment, Inside, Kind,
    Machine, Most, Net, Phase, Ports, Protocol, Rule, Run, SecretFile, SecretRef, Shape, Size,
    UsesService, Wanted, WhenItEnds,
};
pub use machines::{
    AddBlock, AddNet, Back, Capture, CreateEfi, CreateFromPoint, CreateOci, Lifecycle,
    ListMachines, MachineHandle, Machines, Move, RemoveDisks, RemoveMachine, Removed, Resize, Stop,
    UpdateMachine,
};
pub use network::{CreateNetwork, ListNetworks, Network, NetworkHandle, Networks, UpdateNetwork};
pub use point::{
    ListPoints, Point, PointDisk, PointHandle, PointState, Points, ReadyPoint, UpdatePoint,
};
pub use ports::{
    Allocate, Held, ListPorts, PortHandle, PortProtocol, PublicPort, PublicPorts, Range, RangeUse,
    Ranges, Target, UpdatePort,
};
pub use registry::{
    CreateCredential, CredentialHandle, ListCredentials, RegistryCredential, RegistryCredentials,
    UpdateCredential,
};
pub use secrets::{
    CreateStore, ListStores, Secret, SecretStore, Secrets, StoreHandle, UpdateStore,
};
pub use units::Bytes;
pub use wait::{Arrival, Arriving, Watch};
pub use words::UnknownWord;
pub use zones::{
    CreateZone, DnsRecord, ListZones, RecordBy, RecordKind, SetRecord, UpdateZone, Zone,
    ZoneHandle, Zones,
};

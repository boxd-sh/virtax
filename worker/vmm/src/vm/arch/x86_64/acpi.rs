use acpi_tables::Aml;
use acpi_tables::aml::{
    self, AddressSpace, AddressSpaceCacheable, EISAName, IO, Interrupt, Memory32Fixed, Name,
    Package, ResourceTemplate,
};
use acpi_tables::fadt::{FADTBuilder, Flags};
use acpi_tables::gas::{AccessSize, AddressSpace as Space, GAS};
use acpi_tables::madt::{
    EnabledStatus, IoApic, LocalInterruptController, MADT, ProcessorLocalApic,
};
use acpi_tables::mcfg::MCFG;
use acpi_tables::rsdp::Rsdp;
use acpi_tables::sdt::Sdt;
use acpi_tables::xsdt::XSDT;
use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};

use super::layout;
use super::legacy::{RESET, RESET_VALUE, SLEEP_CONTROL, SLEEP_STATUS, SLEEP_TYPE_OFF};

const OEM: [u8; 6] = *b"VIRTAX";
const TABLE: [u8; 8] = *b"VIRTAXVM";
const REVISION: u32 = 1;

fn bytes(table: &dyn Aml) -> Vec<u8> {
    let mut sink = Vec::new();
    table.to_aml_bytes(&mut sink);
    sink
}

fn dsdt(size: u64) -> Vec<u8> {
    let mmio64 = layout::mmio64(size);
    let buses = AddressSpace::new_bus_number(0u16, 0u16);
    let low = AddressSpace::new_memory(
        AddressSpaceCacheable::NotCacheable,
        true,
        layout::MMIO32 as u32,
        (layout::MMIO32 + layout::MMIO32_SIZE - 1) as u32,
        None,
    );
    let high = AddressSpace::new_memory(
        AddressSpaceCacheable::NotCacheable,
        true,
        mmio64,
        mmio64 + layout::MMIO64_SIZE - 1,
        None,
    );
    let pci_resources = ResourceTemplate::new(vec![&buses, &low, &high]);
    let pci_hid = EISAName::new("PNP0A08");
    let pci_cid = EISAName::new("PNP0A03");
    let pci_names = [
        Name::new("_HID".into(), &pci_hid),
        Name::new("_CID".into(), &pci_cid),
        Name::new("_ADR".into(), &0u32),
        Name::new("_SEG".into(), &0u32),
        Name::new("_UID".into(), &0u32),
        Name::new("_BBN".into(), &0u32),
        Name::new("_CRS".into(), &pci_resources),
    ];
    let pci = aml::Device::new(
        "_SB_.PCI0".into(),
        pci_names.iter().map(|name| name as &dyn Aml).collect(),
    );

    let serial_ports = IO::new(layout::SERIAL, layout::SERIAL, 1, 8);
    let serial_interrupt = Interrupt::new(true, true, false, false, layout::SERIAL_IRQ);
    let serial_resources = ResourceTemplate::new(vec![&serial_ports, &serial_interrupt]);
    let serial_hid = EISAName::new("PNP0501");
    let serial_names = [
        Name::new("_HID".into(), &serial_hid),
        Name::new("_UID".into(), &0u32),
        Name::new("_CRS".into(), &serial_resources),
    ];
    let serial = aml::Device::new(
        "_SB_.COM1".into(),
        serial_names.iter().map(|name| name as &dyn Aml).collect(),
    );

    let ecam = Memory32Fixed::new(false, layout::ECAM as u32, layout::ECAM_SIZE as u32);
    let reserved_resources = ResourceTemplate::new(vec![&ecam]);
    let reserved_hid = EISAName::new("PNP0C02");
    let reserved_names = [
        Name::new("_HID".into(), &reserved_hid),
        Name::new("_UID".into(), &1u32),
        Name::new("_CRS".into(), &reserved_resources),
    ];
    let reserved = aml::Device::new(
        "_SB_.MRES".into(),
        reserved_names.iter().map(|name| name as &dyn Aml).collect(),
    );

    let sleep = Package::new(vec![&SLEEP_TYPE_OFF, &0u8, &0u8, &0u8]);
    let off = Name::new("_S5_".into(), &sleep);
    let mut body = Vec::new();
    for item in [&off as &dyn Aml, &pci, &serial, &reserved] {
        item.to_aml_bytes(&mut body);
    }
    let mut table = Sdt::new(*b"DSDT", 36, 6, OEM, TABLE, REVISION);
    table.append_slice(&body);
    table.as_slice().to_vec()
}

fn fadt(dsdt: u64) -> Vec<u8> {
    let port = |address: u16| {
        GAS::new(
            Space::SystemIo,
            8,
            0,
            AccessSize::ByteAccess,
            u64::from(address),
        )
    };
    let mut builder = FADTBuilder::new(OEM, TABLE, REVISION)
        .dsdt_64(dsdt)
        .flag(Flags::HwReducedAcpi)
        .flag(Flags::ResetRegSup)
        .flag(Flags::PwrButton)
        .flag(Flags::SlpButton);
    builder.reset_reg = port(layout::POWER + RESET);
    builder.reset_value = RESET_VALUE;
    builder.sleep_control_reg = port(layout::POWER + SLEEP_CONTROL);
    builder.sleep_status_reg = port(layout::POWER + SLEEP_STATUS);
    builder.hypervisor_vendor_identity = u64::from_le_bytes(*b"VIRTAX\0\0").into();
    bytes(&builder.finalize())
}

fn madt(cpus: u8) -> Vec<u8> {
    let mut table = MADT::new(
        OEM,
        TABLE,
        REVISION,
        LocalInterruptController::Address(layout::LAPIC as u32),
    );
    for id in 0..cpus {
        table.add_structure(ProcessorLocalApic::new(id, id, EnabledStatus::Enabled));
    }
    table.add_structure(IoApic::new(0, layout::IOAPIC as u32, 0));
    bytes(&table)
}

fn mcfg() -> Vec<u8> {
    let mut table = MCFG::new(OEM, TABLE, REVISION);
    table.add_ecam(layout::ECAM, 0, 0, 0);
    bytes(&table)
}

pub fn write(memory: &GuestMemoryMmap, size: u64, cpus: u8) -> anyhow::Result<()> {
    let mut at = layout::ACPI + 0x100;
    let mut place = |table: Vec<u8>| -> anyhow::Result<u64> {
        let here = at;
        anyhow::ensure!(
            here + table.len() as u64 <= layout::ACPI_END,
            "the ACPI tables do not fit below 1 MiB"
        );
        memory.write_slice(&table, GuestAddress(here))?;
        at = (here + table.len() as u64).next_multiple_of(16);
        Ok(here)
    };
    let dsdt = place(dsdt(size))?;
    let fadt = place(fadt(dsdt))?;
    let madt = place(madt(cpus))?;
    let mcfg = place(mcfg())?;
    let mut xsdt = XSDT::new(OEM, TABLE, REVISION);
    for entry in [fadt, madt, mcfg] {
        xsdt.add_entry(entry);
    }
    let xsdt = place(bytes(&xsdt))?;
    memory.write_slice(&bytes(&Rsdp::new(OEM, xsdt)), GuestAddress(layout::ACPI))?;
    Ok(())
}

use super::device::{Device, Outcome, set_bits, write64};
use super::dma::{Arena, Span};
use super::interrupt::{self, Causes, Interrupts};
use super::model::{self, MODELS, Model};
use super::nic::{self, Identity};
use super::plan::Plan;
use super::power;
use super::regs::{
    AUTO_FUNC_BOOT_ENA, CTXT_INFO_ADDR, CTXT_INFO_BOOT_CTRL, DOORBELL_PNVM, FH_INT_STATUS,
    GP_CNTRL, IML_DATA_ADDR, IML_SIZE, INT, LTR_LONG_VAL, LTR_VALUE, MAC_SHADOW_CTRL,
    MSIX_FH_INT_CAUSES, MSIX_HW_INT_CAUSES, SHADOW_ENABLE, UCODE_DRV_GP1_CLR, UREG_CPU_INIT_RUN,
    UREG_DOORBELL_TO_ISR6,
};
use super::rx::{PACKET_MAX, Packet, Rx};
use super::{Error, Hardware};
use crate::firmware::pnvm::{Pnvm, Target};
use crate::firmware::ucode::{CAPA_FRAGMENTED_PNVM_IMG, Ucode};

pub const WAIT_US: u32 = 2_000_000;
pub const ALIVE_COMMAND: u8 = 0x01;
pub const ALIVE_GROUP: u8 = 0x00;
pub const ALIVE_OK: u16 = 0xcafe;
pub const PNVM_GROUP: u8 = 0x0c;
pub const PNVM_COMMAND: u8 = 0xfe;
const RFKILL_HANDSHAKE: u32 = 0x2;
const COMMAND_BLOCKED: u32 = 0x4;
const SLICE_US: u32 = 10_000;
const RECEIVE_BURST: usize = 32;
const SERVICE_US: u32 = 10_000;
const LMAC_ALIVE_BYTES: usize = 48;
const UMAC_ALIVE_BYTES: usize = 16;
const ALIVE_HEAD_BYTES: usize = 4;
const SKU_BYTES: usize = 12;
const PNVM_DESCRIPTORS: u32 = 64 * 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alive {
    pub flags: u16,
    pub lmac_major: u32,
    pub lmac_minor: u32,
    pub umac_major: u32,
    pub umac_minor: u32,
    pub sku: [u32; 3],
}

#[derive(Debug)]
pub struct Running {
    pub identity: Identity,
    pub interrupts: Interrupts,
    pub plan: Plan,
    pub rx: Rx,
    pub alive: Alive,
}

fn word(payload: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([
        payload[at],
        payload[at + 1],
        payload[at + 2],
        payload[at + 3],
    ])
}

pub fn parse_alive(payload: &[u8]) -> Result<Alive, Error> {
    let lmac_copies = match payload.len() {
        len if len == ALIVE_HEAD_BYTES + LMAC_ALIVE_BYTES + UMAC_ALIVE_BYTES => 1,
        len if len >= ALIVE_HEAD_BYTES + 2 * LMAC_ALIVE_BYTES + UMAC_ALIVE_BYTES => 2,
        len => return Err(Error::AliveShape(len)),
    };
    let status = u16::from_le_bytes([payload[0], payload[1]]);
    if status != ALIVE_OK {
        return Err(Error::AliveRefused(status));
    }
    let umac = ALIVE_HEAD_BYTES + lmac_copies * LMAC_ALIVE_BYTES;
    let sku_at = umac + UMAC_ALIVE_BYTES;
    let sku = if payload.len() >= sku_at + SKU_BYTES {
        [
            word(payload, sku_at),
            word(payload, sku_at + 4),
            word(payload, sku_at + 8),
        ]
    } else {
        [0; 3]
    };
    Ok(Alive {
        flags: u16::from_le_bytes([payload[2], payload[3]]),
        lmac_major: word(payload, ALIVE_HEAD_BYTES),
        lmac_minor: word(payload, ALIVE_HEAD_BYTES + 4),
        umac_major: word(payload, umac),
        umac_minor: word(payload, umac + 4),
        sku,
    })
}

pub fn pump(
    hw: &mut impl Hardware,
    interrupts: &Interrupts,
    deadline: u64,
) -> Result<Causes, Error> {
    let now = hw.now_us().ok_or(Error::Clock)?;
    if now >= deadline {
        return Err(Error::Timeout);
    }
    let slice = (deadline - now).min(u64::from(SLICE_US)) as u32;
    if !hw.wait_interrupt(slice) {
        return Ok(Causes::default());
    }
    let causes = interrupts.take(hw);
    if causes.error {
        return Err(Error::Fault);
    }
    Ok(causes)
}

pub fn wait_for(
    hw: &mut impl Hardware,
    interrupts: &Interrupts,
    rx: &mut Rx,
    expect: (u8, u8),
    out: &mut [u8; PACKET_MAX],
) -> Result<Packet, Error> {
    let started = hw.now_us().ok_or(Error::Clock)?;
    let deadline = started + u64::from(WAIT_US);
    let mut restocked = false;
    loop {
        for _ in 0..RECEIVE_BURST {
            let Some(packet) = rx.poll(hw, out)? else {
                break;
            };
            if (packet.group, packet.command) == expect {
                return Ok(packet);
            }
        }
        let causes = pump(hw, interrupts, deadline)?;
        if causes.alive && !restocked {
            timed(hw, b"alive-interrupt", started, Ok(()))?;
            rx.restock(hw);
            restocked = true;
        }
    }
}

fn quiesce(hw: &mut impl Device) -> Result<(), Error> {
    nic::take_ownership(hw)?;
    nic::power_down(hw)?;
    nic::take_ownership(hw)?;
    hw.write32(INT, u32::MAX);
    hw.write32(UCODE_DRV_GP1_CLR, RFKILL_HANDSHAKE);
    hw.write32(UCODE_DRV_GP1_CLR, COMMAND_BLOCKED);
    Ok(())
}

fn kick(hw: &mut impl Hardware, plan: &Plan, interrupts: &Interrupts) -> Result<(), Error> {
    interrupts.enable_load(hw);
    write64(hw, CTXT_INFO_ADDR, plan.context.device);
    write64(hw, IML_DATA_ADDR, plan.loader.device);
    hw.write32(IML_SIZE, plan.loader.bytes);
    set_bits(hw, CTXT_INFO_BOOT_CTRL, AUTO_FUNC_BOOT_ENA);
    hw.write32(LTR_LONG_VAL, LTR_VALUE);
    nic::umac_prph_write(hw, UREG_CPU_INIT_RUN, 1)
}

fn now(device: &mut impl Device) -> u64 {
    device.now_us().unwrap_or(0)
}

fn timed<T>(
    device: &mut impl Device,
    name: &'static [u8],
    since: u64,
    result: Result<T, Error>,
) -> Result<T, Error> {
    let elapsed_ms = device.now_us().unwrap_or(since).saturating_sub(since) / 1000;
    let outcome = match &result {
        Ok(_) => Outcome::Ok,
        Err(Error::Timeout) => Outcome::Timeout,
        Err(_) => Outcome::Error,
    };
    device.report_timed(name, outcome, u32::try_from(elapsed_ms).unwrap_or(u32::MAX));
    result
}

pub fn step<T>(
    device: &mut impl Device,
    name: &'static [u8],
    result: Result<T, Error>,
) -> Result<T, Error> {
    match &result {
        Ok(_) => device.report(name, b"ok"),
        Err(error) => match error.detail() {
            Some(detail) => device.report_detail(name, error.reason(), detail),
            None => device.report(name, error.reason()),
        },
    }
    result
}

pub fn start(
    hw: &mut impl Hardware,
    arena: &mut Arena,
    ucode: &Ucode<'_>,
) -> Result<Running, Error> {
    let found = model::identify(hw, MODELS);
    let row = step(hw, b"pci-id", found)?;
    let powered = power::check_d0(hw);
    step(hw, b"power", powered)?;
    let decoding = power::check_decode(hw);
    step(hw, b"decode", decoding)?;
    let found = nic::identify(hw, row.hw_type);
    let identity = step(hw, b"hw-rev", found)?;
    claim(hw, arena, ucode, row, identity).inspect_err(|_| {
        let since = now(hw);
        let halted = halt(hw);
        let _ = timed(hw, b"halt", since, halted);
    })
}

pub fn halt(hw: &mut impl Device) -> Result<(), Error> {
    interrupt::mask_all(hw);
    let stopped = nic::power_down(hw);
    let detached = nic::disable_bus_master(hw);
    stopped.and(detached)
}

fn claim(
    hw: &mut impl Hardware,
    arena: &mut Arena,
    ucode: &Ucode<'_>,
    row: &'static Model,
    identity: Identity,
) -> Result<Running, Error> {
    let quiet = quiesce(hw);
    step(hw, b"reset", quiet)?;
    let master = nic::enable_bus_master(hw);
    step(hw, b"bus-master", master)?;
    let detected = interrupt::detect(hw);
    let mode = step(hw, b"interrupt-mode", detected)?;
    let powered = nic::power_up(hw);
    step(hw, b"mac-clock", powered)?;
    let configured = interrupt::configure(hw, mode);
    let interrupts = step(hw, b"interrupt-config", configured)?;
    interrupts.disable(hw);
    set_bits(hw, MAC_SHADOW_CTRL, SHADOW_ENABLE);
    let since = now(hw);
    let built = Plan::build(hw, arena, ucode, row);
    let plan = timed(hw, b"firmware-sections-mapped", since, built)?;
    let since = now(hw);
    plan.program(hw, identity.hw_rev as u16);
    timed(hw, b"context-info-written", since, Ok(()))?;
    let mut rx = Rx::new(plan);
    rx.post_all(hw);
    let since = now(hw);
    let kicked = kick(hw, &plan, &interrupts);
    timed(hw, b"kick", since, kicked)?;
    let mut buffer = [0u8; PACKET_MAX];
    let since = now(hw);
    let received = wait_for(
        hw,
        &interrupts,
        &mut rx,
        (ALIVE_GROUP, ALIVE_COMMAND),
        &mut buffer,
    )
    .map(|packet| packet.bytes);
    if let Err(Error::Timeout) = received {
        let registers = [
            (&b"int"[..], hw.read32(INT)),
            (&b"fh-int-status"[..], hw.read32(FH_INT_STATUS)),
            (&b"msix-fh-causes"[..], hw.read32(MSIX_FH_INT_CAUSES)),
            (&b"msix-hw-causes"[..], hw.read32(MSIX_HW_INT_CAUSES)),
            (&b"gp-cntrl"[..], hw.read32(GP_CNTRL)),
        ];
        hw.report_registers(b"alive-registers", Outcome::Timeout.bytes(), &registers);
    }
    let alive = timed(
        hw,
        b"alive",
        since,
        received.and_then(|bytes| parse_alive(&buffer[..bytes])),
    )?;
    interrupts.enable_all(hw);
    Ok(Running {
        identity,
        interrupts,
        plan,
        rx,
        alive,
    })
}

impl Running {
    pub fn needs_pnvm(&self) -> bool {
        self.alive.sku != [0; 3]
    }

    pub fn pnvm_target(&self) -> Target {
        Target {
            mac_type: self.identity.mac_type(),
            rf_id: self.identity.rf_type(),
            sku: self.alive.sku,
        }
    }

    pub fn service(&mut self, hw: &mut impl Hardware) -> Result<(), Error> {
        if hw.wait_interrupt(SERVICE_US) && self.interrupts.take(hw).error {
            return Err(Error::Fault);
        }
        for _ in 0..RECEIVE_BURST {
            if self.rx.poll(hw, &mut [0u8; PACKET_MAX])?.is_none() {
                break;
            }
        }
        Ok(())
    }

    pub fn stop(&self, hw: &mut impl Hardware) -> Result<(), Error> {
        halt(hw)
    }

    fn stage_pnvm(
        &self,
        hw: &mut impl Hardware,
        arena: &mut Arena,
        ucode: &Ucode<'_>,
        pnvm: &Pnvm<'_>,
    ) -> Result<Span, Error> {
        if ucode.has_capa(CAPA_FRAGMENTED_PNVM_IMG) {
            let table = arena.alloc(hw, PNVM_DESCRIPTORS, 64)?;
            table.zero(hw);
            for (index, chunk) in pnvm.chunks().iter().enumerate() {
                let span = arena.alloc(hw, chunk.len() as u32, 64)?;
                span.write(hw, 0, chunk);
                table.write(hw, index as u32 * 8, &span.device.to_le_bytes());
            }
            return Ok(table);
        }
        if pnvm.chunks().len() != 2 {
            return Err(Error::PnvmShape);
        }
        let span = arena.alloc(hw, pnvm.bytes() as u32, 64)?;
        let mut at = 0;
        for chunk in pnvm.chunks() {
            span.write(hw, at, chunk);
            at += chunk.len() as u32;
        }
        Ok(span)
    }

    pub fn load_pnvm(
        &mut self,
        hw: &mut impl Hardware,
        arena: &mut Arena,
        ucode: &Ucode<'_>,
        pnvm: &Pnvm<'_>,
    ) -> Result<(), Error> {
        let since = now(hw);
        let loaded = self.send_pnvm(hw, arena, ucode, pnvm);
        timed(hw, b"pnvm-loaded", since, loaded)
    }

    fn send_pnvm(
        &mut self,
        hw: &mut impl Hardware,
        arena: &mut Arena,
        ucode: &Ucode<'_>,
        pnvm: &Pnvm<'_>,
    ) -> Result<(), Error> {
        let span = self.stage_pnvm(hw, arena, ucode, pnvm)?;
        let config = super::context::pnvm_config(span.device, pnvm.bytes() as u32);
        self.plan
            .scratch
            .write(hw, super::context::scratch_at::PNVM as u32, &config);
        nic::umac_prph_write(hw, UREG_DOORBELL_TO_ISR6, DOORBELL_PNVM)?;
        let mut buffer = [0u8; PACKET_MAX];
        wait_for(
            hw,
            &self.interrupts,
            &mut self.rx,
            (PNVM_GROUP, PNVM_COMMAND),
            &mut buffer,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Options};
    use crate::firmware::ucode::IMAGE_ENTRIES;
    use crate::pcie::context::{CONTEXT_BYTES, SCRATCH_BYTES, context_at, scratch_at};
    use crate::pcie::dma::{PAGE, Span};
    use crate::pcie::plan::{COMPLETION_RINGS, INDEX_BYTES, Plan, TRANSFER_RINGS};
    use crate::pcie::regs::{CTXT_INFO_ADDR, IML_DATA_ADDR, IML_SIZE};
    use crate::synthetic;

    const BUDGET: u32 = 16 << 20;
    const ABOVE_4G: u64 = 0x1_2000_0000;

    fn booted(options: Options) -> (Fake, Running, Arena) {
        let mut fake = Fake::new(options);
        let mut arena = Arena::new(BUDGET);
        let bytes = synthetic::ucode();
        let ucode = Ucode::parse(&bytes).unwrap();
        let running = start(&mut fake, &mut arena, &ucode).unwrap();
        (fake, running, arena)
    }

    fn spans(plan: &Plan) -> [(&'static str, Span); 13] {
        [
            ("context", plan.context),
            ("scratch", plan.scratch),
            ("info", plan.info),
            ("transfer_tail", plan.transfer_tail),
            ("completion_tail", plan.completion_tail),
            ("loader", plan.loader),
            ("cmd_ring", plan.cmd_ring),
            ("cmd_first", plan.cmd_first),
            ("cmd_buffers", plan.cmd_buffers),
            ("rx_ring", plan.rx_ring),
            ("rx_used", plan.rx_used),
            ("rx_status", plan.rx_status),
            ("rx_buffers", plan.rx_buffers),
        ]
    }

    fn le64(bytes: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
    }

    #[test]
    fn no_two_device_structures_overlap() {
        let (_, running, _) = booted(Options::synthetic());
        let all = spans(&running.plan);
        for (index, (name, span)) in all.iter().enumerate() {
            for (other_name, other) in &all[index + 1..] {
                let disjoint = span.device + u64::from(span.bytes) <= other.device
                    || other.device + u64::from(other.bytes) <= span.device;
                assert!(disjoint, "{name} overlaps {other_name}");
            }
        }
    }

    #[test]
    fn device_mastered_rings_and_tables_start_on_a_page_boundary() {
        let (_, running, _) = booted(Options::synthetic());
        let plan = running.plan;
        for (name, span) in [
            ("info", plan.info),
            ("cmd_ring", plan.cmd_ring),
            ("rx_ring", plan.rx_ring),
            ("rx_used", plan.rx_used),
            ("rx_buffers", plan.rx_buffers),
        ] {
            assert_eq!(span.device % u64::from(PAGE), 0, "{name}");
        }
    }

    #[test]
    fn index_arrays_are_large_enough_for_every_ring_the_hardware_can_name() {
        let (_, running, _) = booted(Options::synthetic());
        let plan = running.plan;
        assert!(plan.transfer_tail.bytes >= TRANSFER_RINGS * INDEX_BYTES);
        assert!(plan.completion_tail.bytes >= COMPLETION_RINGS * INDEX_BYTES);
        assert!(plan.rx_status.bytes >= COMPLETION_RINGS * INDEX_BYTES);
    }

    #[test]
    fn context_info_points_at_exactly_the_spans_that_were_allocated() {
        let (mut fake, running, _) = booted(Options::synthetic());
        let plan = running.plan;
        let mut context = [0u8; CONTEXT_BYTES];
        plan.context.read(&mut fake, 0, &mut context);
        let expected = [
            (context_at::PRPH_INFO, plan.info),
            (context_at::COMPLETION_HEAD, plan.rx_status),
            (context_at::TRANSFER_TAIL, plan.transfer_tail),
            (context_at::COMPLETION_TAIL, plan.completion_tail),
            (context_at::TRANSFER_BASE, plan.cmd_ring),
            (context_at::COMPLETION_BASE, plan.rx_used),
            (context_at::SCRATCH_BASE, plan.scratch),
        ];
        for (at, span) in expected {
            assert_eq!(le64(&context, at), span.device, "field at {at}");
        }
        let mut scratch = [0u8; SCRATCH_BYTES];
        plan.scratch.read(&mut fake, 0, &mut scratch);
        assert_eq!(le64(&scratch, scratch_at::FREE_RBD), plan.rx_ring.device);
    }

    #[test]
    fn pool_above_four_gibibytes_reaches_the_device_with_both_address_halves() {
        let options = Options {
            first_base: ABOVE_4G,
            ..Options::synthetic()
        };
        let (mut fake, running, _) = booted(options);
        let plan = running.plan;
        assert!(plan.context.device >= ABOVE_4G);
        let register = |fake: &mut Fake, low: u32| {
            u64::from(fake.read32(low)) | u64::from(fake.read32(low + 4)) << 32
        };
        assert_eq!(register(&mut fake, CTXT_INFO_ADDR), plan.context.device);
        assert_eq!(register(&mut fake, IML_DATA_ADDR), plan.loader.device);
        assert_eq!(fake.read32(IML_SIZE), plan.loader.bytes);
        let mut context = [0u8; CONTEXT_BYTES];
        plan.context.read(&mut fake, 0, &mut context);
        assert_eq!(
            le64(&context, context_at::TRANSFER_TAIL),
            plan.transfer_tail.device
        );
        assert!(fake.violations.is_empty(), "{:?}", fake.violations);
    }

    #[test]
    fn each_firmware_section_is_copied_whole_into_a_page_aligned_buffer() {
        let (mut fake, running, _) = booted(Options::synthetic());
        let plan = running.plan;
        let mut scratch = [0u8; SCRATCH_BYTES];
        plan.scratch.read(&mut fake, 0, &mut scratch);
        let mut placed = Vec::new();
        for table in [scratch_at::LMAC, scratch_at::UMAC, scratch_at::PAGING] {
            for index in 0..IMAGE_ENTRIES {
                let entry = le64(&scratch, table + index * 8);
                if entry == 0 {
                    break;
                }
                assert_eq!(entry % u64::from(PAGE), 0);
                placed.push(entry);
            }
        }
        let wanted = synthetic::expected_sections();
        assert_eq!(placed.len(), wanted.len());
        for (entry, section) in placed.iter().zip(&wanted) {
            let mut copy = vec![0u8; section.len()];
            assert!(fake.device_read_into(*entry, &mut copy));
            assert_eq!(&copy, section);
        }
    }

    #[test]
    #[should_panic(expected = "write past the end of a span")]
    fn span_write_past_its_end_panics_instead_of_writing_beyond() {
        let mut fake = Fake::new(Options::synthetic());
        let mut arena = Arena::new(BUDGET);
        let span = arena.alloc(&mut fake, 64, 64).unwrap();
        span.write(&mut fake, 60, &[0u8; 8]);
    }
}

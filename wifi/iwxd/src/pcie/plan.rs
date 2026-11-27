use super::Error;
use super::context::{CONTEXT_BYTES, Context, SCRATCH_BYTES, Scratch};
use super::dma::{Arena, Dma, Error as DmaError, PAGE, Span};
use super::model::Model;
use crate::firmware::ucode::{IMAGE_ENTRIES, Section, Ucode};

pub const RX_DESCRIPTOR_BYTES: u32 = 16;
pub const RX_COMPLETION_BYTES: u32 = 32;
pub const RX_STATUS_BYTES: u32 = 16;
const INFO_BYTES: u32 = PAGE;
const TRANSFER_TAIL_AT: u32 = PAGE / 2;
const COMPLETION_TAIL_AT: u32 = 3 * PAGE / 4;
const SECTION_ALIGN: u32 = PAGE;
const RING_ALIGN: u32 = 256;

#[derive(Debug, Clone, Copy)]
pub struct Plan {
    pub model: &'static Model,
    pub context: Span,
    pub scratch: Span,
    pub info: Span,
    pub loader: Span,
    pub cmd_ring: Span,
    pub cmd_first: Span,
    pub cmd_buffers: Span,
    pub rx_ring: Span,
    pub rx_used: Span,
    pub rx_status: Span,
    pub rx_buffers: Span,
    umac: [u64; IMAGE_ENTRIES],
    lmac: [u64; IMAGE_ENTRIES],
    paging: [u64; IMAGE_ENTRIES],
    umac_count: usize,
    lmac_count: usize,
    paging_count: usize,
}

fn place(
    dma: &mut impl Dma,
    arena: &mut Arena,
    sections: &[Section<'_>],
    table: &mut [u64; IMAGE_ENTRIES],
) -> Result<usize, DmaError> {
    for (slot, section) in table.iter_mut().zip(sections) {
        let span = arena.alloc(dma, section.data.len() as u32, SECTION_ALIGN)?;
        span.write(dma, 0, section.data);
        *slot = span.device;
    }
    Ok(sections.len())
}

impl Plan {
    pub fn build(
        dma: &mut impl Dma,
        arena: &mut Arena,
        ucode: &Ucode<'_>,
        model: &'static Model,
    ) -> Result<Self, Error> {
        let image = ucode.image()?;
        let mut umac = [0; IMAGE_ENTRIES];
        let mut lmac = [0; IMAGE_ENTRIES];
        let mut paging = [0; IMAGE_ENTRIES];
        let lmac_count = place(dma, arena, image.lmac, &mut lmac)?;
        let umac_count = place(dma, arena, image.umac, &mut umac)?;
        let paging_count = place(dma, arena, image.paging, &mut paging)?;
        let loader = arena.alloc(dma, ucode.loader.len() as u32, RING_ALIGN)?;
        loader.write(dma, 0, ucode.loader);
        let mut ring = |bytes: u32, align: u32| arena.alloc(dma, bytes, align);
        let plan = Self {
            model,
            context: ring(CONTEXT_BYTES as u32, RING_ALIGN)?,
            scratch: ring(SCRATCH_BYTES as u32, RING_ALIGN)?,
            info: ring(INFO_BYTES, PAGE)?,
            loader,
            cmd_ring: ring(model.cmd_entries * model.tfd_bytes, PAGE)?,
            cmd_first: ring(
                model.cmd_entries * model.first_tb_stride,
                model.first_tb_stride,
            )?,
            cmd_buffers: ring(model.cmd_entries * model.cmd_buffer_bytes, RING_ALIGN)?,
            rx_ring: ring(model.rx_entries * RX_DESCRIPTOR_BYTES, PAGE)?,
            rx_used: ring(model.rx_entries * RX_COMPLETION_BYTES, PAGE)?,
            rx_status: ring(RX_STATUS_BYTES, 64)?,
            rx_buffers: ring(model.rx_entries * model.rx_buffer_bytes, PAGE)?,
            umac,
            lmac,
            paging,
            umac_count,
            lmac_count,
            paging_count,
        };
        Ok(plan)
    }

    pub fn program(&self, dma: &mut impl Dma, mac_id: u16) {
        for span in [
            &self.info,
            &self.cmd_ring,
            &self.rx_ring,
            &self.rx_used,
            &self.rx_status,
        ] {
            span.zero(dma);
        }
        let context = Context {
            prph_info: self.info.device,
            completion_head: self.rx_status.device,
            transfer_tail: self.info.device + u64::from(TRANSFER_TAIL_AT),
            completion_tail: self.info.device + u64::from(COMPLETION_TAIL_AT),
            transfer_base: self.cmd_ring.device,
            completion_base: self.rx_used.device,
            transfer_size: (self.model.cmd_entries.ilog2() - 3) as u16,
            completion_size: self.model.rx_entries.ilog2() as u16,
            scratch_base: self.scratch.device,
        };
        self.context.write(dma, 0, &context.encode());
        let scratch = Scratch {
            mac_id,
            free_rbd: self.rx_ring.device,
            umac: &self.umac[..self.umac_count],
            lmac: &self.lmac[..self.lmac_count],
            paging: &self.paging[..self.paging_count],
        };
        self.scratch.write(dma, 0, &scratch.encode());
    }
}

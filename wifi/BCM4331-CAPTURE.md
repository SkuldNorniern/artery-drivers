# BCM4331 capture plan

Status: the BCM4331 driver (`bcm43d`) is withheld from this repository. It is not in the workspace,
the catalogue or the system image until every table below is replaced with values captured from our
own runs on the MacBook Pro 2012 (BCM4331). Only then does the driver come back, under MPL-2.0.

## what gets replaced

- `src/phy/ht/tables.rs`: HT-PHY data tables and upload lists
- `src/phy/ht/channels.rs`: radio 2059 values per channel
- `src/phy/ht/init.rs`: radio 2059 and HT-PHY init sequences

The firmware files (`ucode29_mimo`, `ht0initvals29`, `ht0bsinitvals29`) are not in the repo. `fwcut`
(`tools/brcmfwcut`) cuts them from the closed broadcom-wl object the user supplies, so they stay out
of this plan.

## clean room

Some values also match brcmsmac, which is ISC. ISC is permissive, so that match needs no licence change.

- The person who runs the capture and the person who writes the tables do not read any copyleft driver
  source while doing it. The inputs are the hardware trace and the trace format, nothing else.
- What is kept is register address, value, access width and order. Facts only.
- The extraction script and the generated tables are ours. Write them from the trace.

## capture

1. Boot the MacBook Pro 2012 from our live USB with Linux. Load the closed broadcom-wl driver at the
   version `fwcut` targets (6.30.163.46). It is only used as a stimulus here. Its binary is not copied
   into the repo.
2. Turn on the kernel MMIO tracer before the module loads, and trace BAR0 of the card:

   ```
   echo mmiotrace > /sys/kernel/debug/tracing/current_tracer
   modprobe wl
   ```

   Record the trace for each of these phases separately. Mark the phase boundary in the log by hand:
   - init: module load to association idle
   - tuning: one trace per channel 1 to 13, on a fixed rate, with the channel switch only
   - upload: firmware upload and the table upload that follows it
3. Keep the raw traces as they are, in `captures/<date>-<wl version>/`. Record the sha256 of each file,
   the chip revision, the PCI id and the channel for each tuning trace.
4. Run our extraction over the traces. It groups the writes per phase, keeps the order, and writes
   Rust tables with the trace sha256 in a header line.
5. Replace the three files above in one commit per file. Each commit names the trace it came from.

## proof

- Host tests on the fake card replay the captured sequences and check the order and the values.
- The boot proof on the MacBook Pro 2012 comes before any claim that the card works. Associate to an
  access point and check frames both ways. Host tests alone prove nothing about the card.
- The driver returns to the repository only after every table is replaced, with its licence set to
  MPL-2.0 like the rest of the workspace.

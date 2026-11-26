# artery-drivers

Drivers for Artery that run in ring 3, outside the kernel.

network, storage, input and audio live here. VM devices too (vmxnet3, pvscsi, virtio).
display and GPU drivers are in artery-graphics.

each driver is one package with a `driver.toml` that says which devices it matches,
what hardware it needs (device, DMA, IRQ, firmware) and which driver interface version it speaks.
the supervisor only hands a driver what its manifest asks for.

the driver ABI and the port libraries (nicport, blockport) live in the Artery repo and are tagged by version.

licensed under MPL-2.0.

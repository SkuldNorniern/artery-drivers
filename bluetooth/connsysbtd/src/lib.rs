#![cfg_attr(not(test), no_std)]

#[cfg(target_os = "artery")]
use artery_panic as _;
#[cfg(target_os = "artery")]
use artery_syscall::heap::Allocator;

pub mod beif;
pub mod framing;

#[cfg(target_os = "artery")]
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

use artery_abi::capability::{CAPABILITY_DT_IRQ_1, CAPABILITY_DT_REGION_1};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::CAPABILITY_SERVICE_BROKER;
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require};
use conninfraclient::ask;
use conninfraproto::{Op, Reply, Status};
use controlport::channel::connect_named;

const STAYS_DOWN: i32 = 0;
/// The named service the driver asks for. The supervisor connects it to the service that offers it.
const CONNINFRA: &[u8] = b"conninfra";

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let _window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let _doorbell = require(&mut kernel, CAPABILITY_DT_IRQ_1);
    let broker = require(&mut kernel, CAPABILITY_SERVICE_BROKER);
    write(
        &mut kernel,
        console,
        &[Part::Text(b"connsysbtd: step=probe outcome=ok\n")],
    );

    let Some(session) = connect_named(&mut kernel, &broker, CONNINFRA) else {
        write(
            &mut kernel,
            console,
            &[Part::Text(
                b"connsysbtd: step=conninfra outcome=not-connected\n",
            )],
        );
        exit(&mut kernel, STAYS_DOWN)
    };
    match ask(&mut kernel, &session, Op::PowerUp) {
        Some(Reply {
            status: Status::Ok, ..
        }) => attach(&mut kernel, console),
        Some(Reply { status, step }) => {
            write(
                &mut kernel,
                console,
                &[
                    Part::Text(b"connsysbtd: step=conninfra outcome=refused at="),
                    Part::Text(step.map_or("none", |step| step.name()).as_bytes()),
                    Part::Text(b" status="),
                    Part::Number(status as u32),
                    Part::Text(b"\n"),
                ],
            );
        }
        None => {
            write(
                &mut kernel,
                console,
                &[Part::Text(
                    b"connsysbtd: step=conninfra outcome=no-answer\n",
                )],
            );
        }
    }
    exit(&mut kernel, STAYS_DOWN)
}

/// Maps the BEIF ring once conninfra is up. Refuses with the gap of each unproven fact.
fn attach(kernel: &mut Kernel, console: CapabilityHandle) {
    match beif::attach() {
        Ok(_ring) => {
            write(
                kernel,
                console,
                &[Part::Text(b"connsysbtd: step=beif outcome=mapped\n")],
            );
        }
        Err(gap) => {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"connsysbtd: step=beif outcome=refused gap="),
                    Part::Text(gap.as_bytes()),
                    Part::Text(b"\n"),
                ],
            );
        }
    }
}

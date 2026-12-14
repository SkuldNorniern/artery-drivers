#![cfg_attr(not(test), no_std)]

#[cfg(target_os = "artery")]
use artery_panic as _;

pub mod mcu;
pub mod netd;
pub mod wfdma;

use artery_abi::capability::CAPABILITY_DT_IRQ_1;
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::CAPABILITY_SERVICE_BROKER;
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require};
use conninfraclient::ask;
use conninfraproto::{Reply, Request, Slice, Status};
use controlport::channel::connect_named;

const STAYS_DOWN: i32 = 0;
/// The named service the driver asks for. The supervisor connects it to the service that offers it.
const CONNINFRA: &[u8] = b"conninfra";

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let _wfdma = require(&mut kernel, CAPABILITY_DT_IRQ_1);
    let broker = require(&mut kernel, CAPABILITY_SERVICE_BROKER);
    write(
        &mut kernel,
        console,
        &[Part::Text(b"gen4md: step=probe outcome=ok\n")],
    );

    let Some(session) = connect_named(&mut kernel, &broker, CONNINFRA) else {
        write(
            &mut kernel,
            console,
            &[Part::Text(
                b"gen4md: step=conninfra outcome=not-connected\n",
            )],
        );
        exit(&mut kernel, STAYS_DOWN)
    };
    match ask(&mut kernel, &session, Request::PowerUp) {
        Some(Reply {
            status: Status::Ok, ..
        }) => {
            write(
                &mut kernel,
                console,
                &[Part::Text(b"gen4md: step=conninfra outcome=up\n")],
            );
            lend_wfdma(&mut kernel, &session, console);
            report_netd(&mut kernel, console);
        }
        Some(Reply { status, step }) => {
            write(
                &mut kernel,
                console,
                &[
                    Part::Text(b"gen4md: step=conninfra outcome=refused at="),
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
                &[Part::Text(b"gen4md: step=conninfra outcome=no-answer\n")],
            );
        }
    };
    exit(&mut kernel, STAYS_DOWN)
}

/// Asks conninfrad for the WFDMA slice of the EMI. The slice reaches the driver as a child capability
/// on the session, and the driver never maps the EMI region itself.
fn lend_wfdma(kernel: &mut Kernel, session: &CapabilityHandle, console: CapabilityHandle) {
    let outcome: &[u8] = match ask(kernel, session, Request::Lend(Slice::Wfdma)) {
        Some(Reply {
            status: Status::Ok, ..
        }) => b"lent",
        Some(Reply { status, step }) => {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"gen4md: step=wfdma outcome=refused at="),
                    Part::Text(step.map_or("none", |step| step.name()).as_bytes()),
                    Part::Text(b" status="),
                    Part::Number(status as u32),
                    Part::Text(b"\n"),
                ],
            );
            return;
        }
        None => b"no-answer",
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"gen4md: step=wfdma outcome="),
            Part::Text(outcome),
            Part::Text(b"\n"),
        ],
    );
}

/// Asks netd to register the link. The registration is refused until the join is proven on the device.
fn report_netd(kernel: &mut Kernel, console: CapabilityHandle) {
    let outcome: &[u8] = match netd::register() {
        Ok(()) => b"registered",
        Err(refusal) => {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"gen4md: step=netd outcome=refused gap="),
                    Part::Text(refusal.gap.as_bytes()),
                    Part::Text(b"\n"),
                ],
            );
            return;
        }
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"gen4md: step=netd outcome="),
            Part::Text(outcome),
            Part::Text(b"\n"),
        ],
    );
}

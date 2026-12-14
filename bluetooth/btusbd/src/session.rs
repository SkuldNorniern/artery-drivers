use artery_abi::errno as abi_errno;
use artery_abi::service::ServiceMessage;
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_PEER_CLOSED, WAIT_SOURCE_CHANNEL_READABLE,
    WAIT_STATUS_READY, WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::line::Line;
use artery_program::{Kernel, exit, kernel as machine};
use controlport::channel::{ServiceInput, receive_service_input, send_service};
use hcilink::bridge::{self, Host, POLL_MS, Stop};
use hcilink::transport::Transport;
use hciport::VERSION;
use hciport::assembler::Assembler;
use hciport::channel as port;
use hciport::message::{Kind, MAX_BYTES, Message, PACKET_MAX};

const CONTROL_KEY: u64 = 1;
const CONTROL_CLOSED_KEY: u64 = 2;
const HOST_CLOSED_KEY: u64 = 3;
const EXIT_FAILED: i32 = 1;

pub fn say(kernel: &mut Kernel, console: CapabilityHandle, text: &[u8]) {
    let mut line = Line::new();
    line.text(b"btusbd: ").text(text).text(b"\n");
    let _ = line.write(kernel, console);
}

pub fn step(kernel: &mut Kernel, console: CapabilityHandle, name: &str, outcome: &str) {
    let mut line = Line::new();
    line.text(b"btusbd: step=")
        .text(name.as_bytes())
        .text(b" outcome=")
        .text(outcome.as_bytes())
        .text(b"\n");
    let _ = line.write(kernel, console);
}

pub fn intel_state(kernel: &mut Kernel, console: CapabilityHandle, outcome: &str) {
    let mut line = Line::new();
    line.text(b"btusbd: intel step=state outcome=")
        .text(outcome.as_bytes())
        .text(b"\n");
    let _ = line.write(kernel, console);
}

pub fn intel_step(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    name: &str,
    outcome: &str,
    ms: u32,
) {
    let mut line = Line::new();
    line.text(b"btusbd: intel step=")
        .text(name.as_bytes())
        .text(b" outcome=")
        .text(outcome.as_bytes())
        .text(b" ms=")
        .number(ms)
        .text(b"\n");
    let _ = line.write(kernel, console);
}

struct Port {
    kernel: Kernel,
    endpoint: Option<CapabilityHandle>,
    assembler: Assembler,
    id: u8,
}

impl Port {
    fn new() -> Self {
        Self {
            kernel: machine(),
            endpoint: None,
            assembler: Assembler::new(),
            id: 0,
        }
    }
}

impl Host for Port {
    fn next(&mut self, packet: &mut [u8; PACKET_MAX]) -> Option<(Kind, usize)> {
        let endpoint = self.endpoint?;
        loop {
            let mut payload = [0u8; MAX_BYTES];
            match port::receive(&mut self.kernel, &endpoint, &mut payload)? {
                Message::Fragment(fragment) => {
                    if let Ok(Some(complete)) = self.assembler.push(&fragment) {
                        let length = complete.data.len();
                        packet[..length].copy_from_slice(complete.data);
                        return Some((complete.kind, length));
                    }
                }
                Message::Hello(_) => {}
            }
        }
    }

    fn send(&mut self, kind: Kind, packet: &[u8]) -> bool {
        let Some(endpoint) = self.endpoint else {
            return true;
        };
        self.id = self.id.wrapping_add(1);
        port::send_packet(&mut self.kernel, &endpoint, kind, self.id, packet)
    }
}

fn register(
    kernel: &mut Kernel,
    wait: CapabilityHandle,
    subject: CapabilityHandle,
    key: u64,
    source: u32,
) {
    let registration = WaitRegistration {
        wait,
        subject,
        key,
        trigger: WAIT_TRIGGER_LEVEL,
        source,
    };
    if kernel.wait_register(&registration).status != 0 {
        exit(kernel, EXIT_FAILED);
    }
}

fn attach(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    wait: CapabilityHandle,
    host: &mut Port,
    endpoint: CapabilityHandle,
) {
    if host.endpoint.is_some() {
        let _ = kernel.channel_close(&endpoint);
        say(kernel, console, b"host session refused; one is open");
        return;
    }
    register(
        kernel,
        wait,
        endpoint,
        HOST_CLOSED_KEY,
        WAIT_SOURCE_CHANNEL_PEER_CLOSED,
    );
    let _ = port::send(kernel, &endpoint, &Message::Hello(VERSION));
    host.endpoint = Some(endpoint);
    host.assembler = Assembler::new();
    say(kernel, console, b"host session open");
}

fn detach(kernel: &mut Kernel, console: CapabilityHandle, wait: CapabilityHandle, host: &mut Port) {
    if let Some(endpoint) = host.endpoint.take() {
        let _ = kernel.wait_unregister(&wait, &endpoint);
        let _ = kernel.channel_close(&endpoint);
        say(kernel, console, b"host session ended");
    }
}

pub fn run<T: Transport>(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    control: CapabilityHandle,
    mut transport: T,
) -> ! {
    let mut wait = CapabilityHandle::empty();
    if kernel.wait_create(&mut wait).status != 0 {
        exit(kernel, EXIT_FAILED);
    }
    register(
        kernel,
        wait,
        control,
        CONTROL_KEY,
        WAIT_SOURCE_CHANNEL_READABLE,
    );
    register(
        kernel,
        wait,
        control,
        CONTROL_CLOSED_KEY,
        WAIT_SOURCE_CHANNEL_PEER_CLOSED,
    );
    let mut host = Port::new();
    loop {
        let mut events = [WaitEvent::empty(); 4];
        match kernel.wait(&wait, &mut events, i64::from(POLL_MS)).status {
            0 | abi_errno::ETIMEDOUT => {}
            _ => exit(kernel, EXIT_FAILED),
        }
        let ready = |key: u64| {
            events
                .iter()
                .any(|event| event.key == key && event.status == WAIT_STATUS_READY)
        };
        if ready(CONTROL_CLOSED_KEY) {
            exit(kernel, 0);
        }
        if ready(CONTROL_KEY) {
            match receive_service_input(kernel, &control) {
                Some(ServiceInput::Stop) => {
                    let _ = send_service(kernel, &control, &ServiceMessage::stopping());
                    exit(kernel, 0);
                }
                Some(ServiceInput::Session(endpoint)) => {
                    attach(kernel, console, wait, &mut host, endpoint);
                }
                Some(ServiceInput::NicSession(endpoint)) => {
                    let _ = kernel.channel_close(&endpoint);
                }
                None => {}
            }
        }
        if ready(HOST_CLOSED_KEY) {
            detach(kernel, console, wait, &mut host);
        }
        match bridge::pump(&mut transport, &mut host) {
            Ok(()) => {}
            Err(Stop::Host) => detach(kernel, console, wait, &mut host),
            Err(Stop::Transport(_)) => {
                say(kernel, console, b"transport lost");
                exit(kernel, EXIT_FAILED);
            }
        }
    }
}

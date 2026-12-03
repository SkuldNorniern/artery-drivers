use crate::error::Error;
use crate::transport::Transport;

pub const HEADER_BYTES: usize = 8;
pub const MAX_PAYLOAD: usize = 255;
pub const MAX_FRAME: usize = HEADER_BYTES + MAX_PAYLOAD;
pub const MAX_SEND: usize = 512;
pub const FRAMES_PER_REPLY: usize = 16;
pub const CONTROL_ENDPOINT: u8 = 0;
pub const WMI_CONTROL_SERVICE: u16 = 0x0100;
pub const WMI_BEACON_SERVICE: u16 = 0x0101;
pub const WMI_CAB_SERVICE: u16 = 0x0102;
pub const WMI_UAPSD_SERVICE: u16 = 0x0103;
pub const WMI_MGMT_SERVICE: u16 = 0x0104;
pub const WMI_DATA_VO_SERVICE: u16 = 0x0105;
pub const WMI_DATA_VI_SERVICE: u16 = 0x0106;
pub const WMI_DATA_BE_SERVICE: u16 = 0x0107;
pub const WMI_DATA_BK_SERVICE: u16 = 0x0108;

const FLAG_TRAILER: u8 = 0x02;
const ENDPOINT_MAX: u8 = 22;

const MSG_READY: u16 = 1;
const MSG_CONNECT_SERVICE: u16 = 2;
const MSG_CONNECT_SERVICE_RESPONSE: u16 = 3;
const MSG_SETUP_COMPLETE: u16 = 4;
const MSG_CONFIG_PIPE: u16 = 5;

pub struct Frame<'a> {
    pub endpoint: u8,
    pub payload: &'a [u8],
}

pub fn encode(endpoint: u8, payload: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    let total = HEADER_BYTES + payload.len();
    if payload.len() > u16::MAX as usize || out.len() < total {
        return Err(Error::TooLong);
    }
    out[0] = endpoint;
    out[1] = 0;
    out[2..4].copy_from_slice(&(payload.len() as u16).to_be_bytes());
    out[4..HEADER_BYTES].fill(0);
    out[HEADER_BYTES..total].copy_from_slice(payload);
    Ok(total)
}

pub fn decode(frame: &[u8]) -> Result<Frame<'_>, Error> {
    if frame.len() < HEADER_BYTES {
        return Err(Error::Malformed);
    }
    let trailer = frame[1] & FLAG_TRAILER != 0;
    if trailer && frame[0] == CONTROL_ENDPOINT {
        return Err(Error::Malformed);
    }
    let length = u16::from_be_bytes([frame[2], frame[3]]) as usize;
    let payload = frame
        .get(HEADER_BYTES..HEADER_BYTES + length)
        .ok_or(Error::Malformed)?;
    let payload = if trailer {
        let cut = usize::from(frame[4]);
        payload
            .get(..payload.len().checked_sub(cut).ok_or(Error::Malformed)?)
            .ok_or(Error::Malformed)?
    } else {
        payload
    };
    Ok(Frame {
        endpoint: frame[0],
        payload,
    })
}

fn message_id(payload: &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes([*payload.first()?, *payload.get(1)?]))
}

pub enum Control {
    Ready,
    ConnectResponse {
        service: u16,
        status: u8,
        endpoint: u8,
    },
    Other,
}

pub fn control(payload: &[u8]) -> Option<Control> {
    Some(match message_id(payload)? {
        MSG_READY => Control::Ready,
        MSG_CONNECT_SERVICE_RESPONSE => Control::ConnectResponse {
            service: u16::from_be_bytes([*payload.get(2)?, *payload.get(3)?]),
            status: *payload.get(4)?,
            endpoint: *payload.get(5)?,
        },
        _ => Control::Other,
    })
}

pub struct Htc<T> {
    transport: T,
}

impl<T: Transport> Htc<T> {
    pub const fn new(transport: T) -> Self {
        Self { transport }
    }

    pub fn transport(&mut self) -> &mut T {
        &mut self.transport
    }

    pub fn pause(&mut self, microseconds: u32) {
        self.transport.pause(microseconds);
    }

    pub fn send(&mut self, endpoint: u8, payload: &[u8]) -> Result<(), Error> {
        let mut frame = [0u8; MAX_SEND];
        let total = encode(endpoint, payload, &mut frame)?;
        self.transport
            .interrupt_out(&frame[..total])
            .map_err(Error::Transport)
    }

    pub fn receive<'a>(&mut self, buffer: &'a mut [u8; MAX_FRAME]) -> Result<Frame<'a>, Error> {
        let length = self
            .transport
            .interrupt_in(buffer)
            .map_err(Error::Transport)?;
        decode(&buffer[..length])
    }

    pub fn wait_ready(&mut self) -> Result<(), Error> {
        for _ in 0..FRAMES_PER_REPLY {
            let mut buffer = [0u8; MAX_FRAME];
            let frame = self.receive(&mut buffer)?;
            if frame.endpoint == CONTROL_ENDPOINT
                && matches!(control(frame.payload), Some(Control::Ready))
            {
                return Ok(());
            }
        }
        Err(Error::NoReply)
    }

    pub fn connect_service(&mut self, service: u16, ul_pipe: u8, dl_pipe: u8) -> Result<u8, Error> {
        let [service_hi, service_lo] = service.to_be_bytes();
        let [msg_hi, msg_lo] = MSG_CONNECT_SERVICE.to_be_bytes();
        let request = [
            msg_hi, msg_lo, service_hi, service_lo, 0, 0, dl_pipe, ul_pipe, 0, 0,
        ];
        self.send(CONTROL_ENDPOINT, &request)?;
        for _ in 0..FRAMES_PER_REPLY {
            let mut buffer = [0u8; MAX_FRAME];
            let frame = self.receive(&mut buffer)?;
            if frame.endpoint != CONTROL_ENDPOINT {
                continue;
            }
            let Some(Control::ConnectResponse {
                service: answered,
                status,
                endpoint,
            }) = control(frame.payload)
            else {
                continue;
            };
            if answered != service {
                continue;
            }
            if status != 0 {
                return Err(Error::Refused(status));
            }
            if endpoint == CONTROL_ENDPOINT || endpoint >= ENDPOINT_MAX {
                return Err(Error::BadEndpoint(endpoint));
            }
            return Ok(endpoint);
        }
        Err(Error::NoReply)
    }

    pub fn config_pipe(&mut self, pipe: u8, credits: u8) -> Result<(), Error> {
        let [msg_hi, msg_lo] = MSG_CONFIG_PIPE.to_be_bytes();
        self.send(CONTROL_ENDPOINT, &[msg_hi, msg_lo, pipe, credits])
    }

    pub fn setup_complete(&mut self) -> Result<(), Error> {
        let [msg_hi, msg_lo] = MSG_SETUP_COMPLETE.to_be_bytes();
        self.send(CONTROL_ENDPOINT, &[msg_hi, msg_lo])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_frame_decodes_back_to_its_endpoint_and_payload() {
        let mut out = [0u8; 16];
        let total = encode(3, &[1, 2, 3], &mut out).expect("encode");
        let frame = decode(&out[..total]).expect("decode");
        assert_eq!((frame.endpoint, frame.payload), (3, &[1, 2, 3][..]));
    }

    #[test]
    fn trailer_on_the_control_endpoint_is_refused_as_malformed() {
        let frame = [0, 2, 0, 0, 0, 0, 0, 0];
        assert!(matches!(decode(&frame), Err(Error::Malformed)));
    }

    #[test]
    fn frame_claiming_more_payload_than_it_holds_is_malformed() {
        let frame = [0, 0, 0, 9, 0, 0, 0, 0, 1, 2];
        assert!(matches!(decode(&frame), Err(Error::Malformed)));
    }

    #[test]
    fn payload_larger_than_the_output_buffer_is_refused() {
        let mut out = [0u8; 8];
        assert!(matches!(encode(0, &[0; 4], &mut out), Err(Error::TooLong)));
    }
}

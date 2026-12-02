use super::commands::{DataQueue, Received};
use super::{Event, Fake, Frame};

const GROUP_LONG: u8 = 1;
const GROUP_DATA_PATH: u8 = 5;
const GROUP_REGULATORY: u8 = 0xc;
const NVM_ACCESS_COMPLETE: u8 = 0x00;
const NVM_GET_INFO: u8 = 0x02;
const SCD_QUEUE_CONFIG: u8 = 0x17;
const ADD_STA: u8 = 0x18;
const ADD_STA_KEY: u8 = 0x17;
const MCC_UPDATE: u8 = 0xc8;
const SCAN_REQUEST: u8 = 0x0d;
const INIT_COMPLETE: u8 = 0x04;
const SCAN_COMPLETE: u8 = 0x0f;
const NOTIFICATION: u16 = 0x8000;
const SCD_ADD: u32 = 0;
const SIZE_CODE_BASE: u32 = 3;
const NOTIFY_DELAY_US: u64 = 500;

impl Fake {
    pub(super) fn station_reply(&mut self, command: &Received) -> Vec<u8> {
        match (command.group, command.command) {
            (GROUP_REGULATORY, NVM_ACCESS_COMPLETE) => {
                let ready = Frame {
                    group: 0,
                    command: INIT_COMPLETE,
                    sequence: NOTIFICATION,
                    payload: vec![0; 4],
                };
                self.schedule(NOTIFY_DELAY_US, Event::Deliver(vec![ready]));
                vec![0; 4]
            }
            (GROUP_REGULATORY, NVM_GET_INFO) => self.options.nvm_info.clone(),
            (GROUP_LONG, MCC_UPDATE) => {
                let mut reply = vec![0u8; 20];
                reply[4..6].copy_from_slice(b"ZZ".as_slice());
                reply
            }
            (GROUP_LONG, ADD_STA | ADD_STA_KEY) => 1u32.to_le_bytes().to_vec(),
            (GROUP_LONG, SCAN_REQUEST) => {
                let done = Frame {
                    group: 0,
                    command: SCAN_COMPLETE,
                    sequence: NOTIFICATION,
                    payload: self.scan_complete_payload(),
                };
                self.schedule(NOTIFY_DELAY_US, Event::Deliver(vec![done]));
                vec![0; 4]
            }
            (GROUP_DATA_PATH, SCD_QUEUE_CONFIG) => self.configure_queue(&command.payload),
            _ => vec![0; 4],
        }
    }

    fn scan_complete_payload(&self) -> Vec<u8> {
        let mut payload = vec![0u8; 16];
        payload[6] = self.options.scan_status;
        payload
    }

    fn configure_queue(&mut self, payload: &[u8]) -> Vec<u8> {
        let word = |at: usize| u32::from_le_bytes(payload[at..at + 4].try_into().unwrap_or([0; 4]));
        let long = |at: usize| u64::from_le_bytes(payload[at..at + 8].try_into().unwrap_or([0; 8]));
        if word(0) != SCD_ADD {
            return vec![0; 8];
        }
        let queue = 1;
        self.queues.insert(
            queue,
            DataQueue {
                ring: long(28),
                byte_counts: long(20),
                entries: 1 << (word(16) + SIZE_CODE_BASE),
                read: 0,
            },
        );
        let mut reply = vec![0u8; 8];
        reply[..2].copy_from_slice(&(queue as u16).to_le_bytes());
        reply
    }
}

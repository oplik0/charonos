use embassy_usb::Builder;
use embassy_usb::driver::{Driver, Endpoint, EndpointIn, EndpointOut};

/// CCID Command message types (PC to RDR)
const PC_TO_RDR_GET_SLOT_STATUS: u8 = 0x65;
const PC_TO_RDR_ICC_POWER_ON: u8 = 0x62;
const PC_TO_RDR_ICC_POWER_OFF: u8 = 0x63;
const PC_TO_RDR_XFR_BLOCK: u8 = 0x6f;
const PC_TO_RDR_GET_PARAMETERS: u8 = 0x6c;
const PC_TO_RDR_RESET_PARAMETERS: u8 = 0x6d;
const PC_TO_RDR_SET_PARAMETERS: u8 = 0x61;

/// CCID Response message types (RDR to PC)
const RDR_TO_PC_DATA_BLOCK: u8 = 0x80;
const RDR_TO_PC_SLOT_STATUS: u8 = 0x81;
const RDR_TO_PC_PARAMETERS: u8 = 0x82;

/// CCID Status values
const STATUS_NO_ICC_PRESENT: u8 = 0x02; // bmICCStatus = 2
const STATUS_COMMAND_FAILED: u8 = 0x40; // bmCommandStatus = 1 << 6

/// CCID Error codes
const ERROR_ICC_MUTE: u8 = 0xfe;

/// CCID functional descriptor
const CCID_DESC_TYPE: u8 = 0x21;
const CCID_FUNCTIONAL_DESCRIPTOR: [u8; 52] = [
    0x10, 0x01, // bcdCCID = 1.10
    0x00, // bMaxSlotIndex = 0 (one slot)
    0x07, // bVoltageSupport = 5V, 3V, 1.8V
    0x02, 0x00, 0x00, 0x00, // dwProtocols = bit1=T=1
    0xa0, 0x0f, 0x00, 0x00, // dwDefaultClock = 3600 kHz
    0xa0, 0x0f, 0x00, 0x00, // dwMaximumClock = 3600 kHz
    0x00, // bNumClockSupported = 0
    0x00, 0xb0, 0x04, 0x00, // dwDataRate = 307200 bps
    0x00, 0xb0, 0x04, 0x00, // dwMaxDataRate = 307200 bps
    0x00, // bNumDataRatesSupported = 0
    0xf6, 0x0b, 0x00, 0x00, // dwMaxIFSD = 0
    0x00, 0x00, 0x00, 0x00, // dwSynchProtocols = 0
    0x00, 0x00, 0x00, 0x00, // dwMechanical = 0
    0xfe, 0x00, 0x04, 0x00, // dwFeatures = 000400FE
    0x00, 0x0c, 0x00, 0x00, // dwMaxCCIDMessageLength = 256
    0xff, // bClassGetResponse = 0
    0xff, // bClassEnvelope = 0
    0x00, 0x00, // wLcdLayout = 0
    0x00, // bPINSupport = 0
    0x01, // bMaxCCIDBusySlots = 1
];

/// State for SmartCard class
pub struct SmartCardState;

impl SmartCardState {
    pub const fn new() -> Self {
        SmartCardState
    }
}

/// CCID message header (common to all CCID messages)
#[repr(C)]
#[derive(Clone, Copy)]
struct CcidMessageHeader {
    message_type: u8,
    length: [u8; 4], // dwLength (little endian)
    slot: u8,        // bSlot
    seq: u8,         // bSeq
    status: u8,      // bStatus
    error: u8,       // bError
    specific: u8,    // Command-specific byte
}

impl CcidMessageHeader {
    fn new(
        message_type: u8,
        length: u32,
        slot: u8,
        seq: u8,
        status: u8,
        error: u8,
        specific: u8,
    ) -> Self {
        Self {
            message_type,
            length: length.to_le_bytes(),
            slot,
            seq,
            status,
            error,
            specific,
        }
    }

    fn as_bytes(&self) -> [u8; 10] {
        [
            self.message_type,
            self.length[0],
            self.length[1],
            self.length[2],
            self.length[3],
            self.slot,
            self.seq,
            self.status,
            self.error,
            self.specific,
        ]
    }
}

pub struct SmartCardClass<'d, D: Driver<'d>> {
    read_ep: D::EndpointOut,
    write_ep: D::EndpointIn,
    _comm_ep: D::EndpointIn,
    _state: &'d mut SmartCardState,
}

impl<'d, D: Driver<'d>> SmartCardClass<'d, D> {
    /// Create a new SmartCard class instance
    pub fn new(
        builder: &mut Builder<'d, D>,
        state: &'d mut SmartCardState,
        max_packet_size: u16,
    ) -> Self {
        let mut func = builder.function(0x0b, 0x00, 0x00);
        let mut iface = func.interface();
        let mut alt = iface.alt_setting(0x0b, 0x00, 0x00, None);
        alt.descriptor(CCID_DESC_TYPE, &CCID_FUNCTIONAL_DESCRIPTOR);

        let read_ep = alt.endpoint_bulk_out(None, max_packet_size);
        let write_ep = alt.endpoint_bulk_in(None, max_packet_size);
        let comm_ep = alt.endpoint_interrupt_in(None, 8, 32);

        SmartCardClass {
            read_ep,
            write_ep,
            _comm_ep: comm_ep,
            _state: state,
        }
    }

    /// Run the SmartCard class task
    pub async fn run(&mut self) -> ! {
        log::debug!("SmartCard class task started");
        self.read_ep.wait_enabled().await;
        let mut buf = [0u8; 64];

        loop {
            log::info!("Awaiting CCID command");
            match self.read_ep.read(&mut buf).await {
                Ok(n) if n >= 10 => {
                    log::info!("Read CCID command");
                    // Parse the command header
                    if let Some(response) = self.handle_ccid_command(&buf[..n]) {
                        // Send response
                        let _ = self.write_ep.write(&response).await;
                    }
                }
                _ => {
                    // Ignore malformed or short packets
                }
            }
        }
    }

    /// Handle incoming CCID command and generate response
    fn handle_ccid_command(&mut self, data: &[u8]) -> Option<[u8; 10]> {
        if data.len() < 10 {
            return None;
        }

        let message_type = data[0];
        let slot = data[5];
        let seq = data[6];

        match message_type {
            PC_TO_RDR_GET_SLOT_STATUS => {
                // Respond with "no card present"
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_SLOT_STATUS,
                    0, // dwLength = 0
                    slot,
                    seq,
                    STATUS_NO_ICC_PRESENT, // bStatus = 0x02 (no ICC)
                    0,                     // bError = 0 (command succeeded)
                    0,                     // bClockStatus = 0 (clock running)
                );
                Some(header.as_bytes())
            }

            PC_TO_RDR_ICC_POWER_ON => {
                // Power on failed - no card present
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_DATA_BLOCK,
                    0, // dwLength = 0 (no ATR data)
                    slot,
                    seq,
                    STATUS_COMMAND_FAILED | STATUS_NO_ICC_PRESENT, // 0x42
                    ERROR_ICC_MUTE,                                // bError = 0xFE
                    0,                                             // bChainParameter = 0
                );
                Some(header.as_bytes())
            }

            PC_TO_RDR_ICC_POWER_OFF => {
                // Power off - just say no card
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_SLOT_STATUS,
                    0, // dwLength = 0
                    slot,
                    seq,
                    STATUS_NO_ICC_PRESENT, // bStatus = 0x02
                    0,                     // bError = 0
                    0,                     // bClockStatus = 0
                );
                Some(header.as_bytes())
            }

            PC_TO_RDR_XFR_BLOCK => {
                // Transfer block failed - no card
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_DATA_BLOCK,
                    0, // dwLength = 0
                    slot,
                    seq,
                    STATUS_COMMAND_FAILED | STATUS_NO_ICC_PRESENT, // 0x42
                    ERROR_ICC_MUTE,                                // bError = 0xFE
                    0,                                             // bChainParameter = 0
                );
                Some(header.as_bytes())
            }

            PC_TO_RDR_GET_PARAMETERS => {
                // Get parameters failed - no card
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_PARAMETERS,
                    0, // dwLength = 0
                    slot,
                    seq,
                    STATUS_COMMAND_FAILED | STATUS_NO_ICC_PRESENT, // 0x42
                    ERROR_ICC_MUTE,                                // bError = 0xFE
                    0,                                             // bProtocolNum = 0
                );
                Some(header.as_bytes())
            }

            PC_TO_RDR_SET_PARAMETERS | PC_TO_RDR_RESET_PARAMETERS => {
                // Set/Reset parameters failed - no card
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_PARAMETERS,
                    0, // dwLength = 0
                    slot,
                    seq,
                    STATUS_COMMAND_FAILED | STATUS_NO_ICC_PRESENT, // 0x42
                    ERROR_ICC_MUTE,                                // bError = 0xFE
                    0,                                             // bProtocolNum = 0
                );
                Some(header.as_bytes())
            }

            _ => {
                // Unknown command - respond with slot status
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_SLOT_STATUS,
                    0, // dwLength = 0
                    slot,
                    seq,
                    STATUS_NO_ICC_PRESENT, // bStatus = 0x02
                    0,                     // bError = 0
                    0,                     // bClockStatus = 0
                );
                Some(header.as_bytes())
            }
        }
    }
}

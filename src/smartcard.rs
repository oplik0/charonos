use embassy_sync::blocking_mutex::CriticalSectionMutex;
use embassy_usb::Builder;
use embassy_usb::driver::{Driver, Endpoint, EndpointIn, EndpointOut};

use crate::apps::piv_min::PivMinimal;
use crate::router::Router;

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
const STATUS_ICC_PRESENT_ACTIVE: u8 = 0x00; // bmICCStatus = 0 (card present and active)
const STATUS_COMMAND_FAILED: u8 = 0x40; // bmCommandStatus = 1 << 6

/// PIV-compatible ATR (Answer To Reset) - identifies as PIV smart card
const PIV_ATR: &[u8] = &[
    0x3B, // TS: Initial character — direct convention
    0xF8, // T0: Y=0b1111 (TA1, TB1, TC1, TD1 present), K=8 historical bytes
    0x13, // TA1: FI=1 (F=372), DI=3 (D=4) → ETU = 93 cycles
    0x00, // TB1: VPP not used
    0x00, // TC1: Extra guard time (N = 0)
    0x81, // TD1: Protocol T=1, TD2 present
    0x31, // TD2: Protocol T=1, TA3 + TB3 present
    0xFE, // TA3: IFSC = 254 bytes
    0x15, // TB3: BWI = 1, CWI = 5
    // "39C3-CDC"
    0x33, 0x39, 0x43, 0x33, 0x2D, 0x43, 0x44, 0x43,
    0xA3, // TCK: XOR checksum over T0..historical bytes (valid for T=1)
];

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

static PIV_APP: CriticalSectionMutex<PivMinimal> = CriticalSectionMutex::new(PivMinimal::new());

/// State for SmartCard class
pub struct SmartCardState<'a> {
    router: Router<'a>,
}

impl<'a> SmartCardState<'a> {
    pub const fn new() -> Self {
        SmartCardState {
            router: Router::new(&PIV_APP),
        }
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
    state: &'d mut SmartCardState<'d>,
}

impl<'d, D: Driver<'d>> SmartCardClass<'d, D> {
    /// Create a new SmartCard class instance
    pub fn new(
        builder: &mut Builder<'d, D>,
        state: &'d mut SmartCardState<'d>,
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
            state,
        }
    }

    /// Run the SmartCard class task
    pub async fn run(&mut self) -> ! {
        log::debug!("SmartCard class task started");
        self.read_ep.wait_enabled().await;
        let mut buf = [0u8; 64];
        let mut response_buf = [0u8; 512]; // Large buffer for APDU responses

        loop {
            log::debug!("Awaiting CCID command");
            match self.read_ep.read(&mut buf).await {
                Ok(n) if n >= 10 => {
                    log::debug!("Read CCID command: {} bytes", n);
                    if n > 60 {
                        log::warn!("CCID command approaching buffer limit: {}/64 bytes", n);
                    }
                    // Parse the command header and generate response
                    if let Some(response_len) =
                        self.handle_ccid_command(&buf[..n], &mut response_buf)
                    {
                        log::debug!("CCID response: {} bytes", response_len);
                        if response_len > 400 {
                            log::warn!(
                                "CCID response approaching buffer limit: {}/512 bytes",
                                response_len
                            );
                        }
                        // Send response
                        let _ = self.write_ep.write(&response_buf[..response_len]).await;
                    }
                }
                _ => {
                    log::debug!("Ignoring malformed or short CCID packet: {:?}", buf);
                }
            }
        }
    }

    /// Handle incoming CCID command and generate response
    fn handle_ccid_command(&mut self, data: &[u8], response_buf: &mut [u8]) -> Option<usize> {
        if data.len() < 10 {
            log::debug!("CCID command too short: {} bytes", data.len());
            return None;
        }

        let message_type = data[0];
        let _length = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
        let slot = data[5];
        let seq = data[6];

        match message_type {
            PC_TO_RDR_GET_SLOT_STATUS => {
                log::debug!("Handling GetSlotStatus");
                // Respond with "card present and active"
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_SLOT_STATUS,
                    0, // dwLength = 0
                    slot,
                    seq,
                    STATUS_ICC_PRESENT_ACTIVE, // bStatus = 0x00 (card present)
                    0,                         // bError = 0 (command succeeded)
                    0,                         // bClockStatus = 0 (clock running)
                );
                let header_bytes = header.as_bytes();
                response_buf[..10].copy_from_slice(&header_bytes);
                Some(10)
            }

            PC_TO_RDR_ICC_POWER_ON => {
                log::debug!("Handling IccPowerOn - returning ATR");
                self.state.router.reset();
                // Power on success - return ATR
                let atr_len = PIV_ATR.len();
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_DATA_BLOCK,
                    atr_len as u32, // dwLength = ATR length
                    slot,
                    seq,
                    STATUS_ICC_PRESENT_ACTIVE, // bStatus = 0x00 (card present, command OK)
                    0,                         // bError = 0 (success)
                    0,                         // bChainParameter = 0
                );
                let header_bytes = header.as_bytes();
                response_buf[..10].copy_from_slice(&header_bytes);
                response_buf[10..10 + atr_len].copy_from_slice(PIV_ATR);
                log::debug!("Sent ATR: {} bytes", atr_len);
                Some(10 + atr_len)
            }

            PC_TO_RDR_ICC_POWER_OFF => {
                log::debug!("Handling IccPowerOff");
                self.state.router.reset();
                // Power off - card goes inactive but still present
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_SLOT_STATUS,
                    0, // dwLength = 0
                    slot,
                    seq,
                    STATUS_ICC_PRESENT_ACTIVE, // Keep reporting card present
                    0,                         // bError = 0
                    0,                         // bClockStatus = 0
                );
                let header_bytes = header.as_bytes();
                response_buf[..10].copy_from_slice(&header_bytes);
                Some(10)
            }

            PC_TO_RDR_XFR_BLOCK => {
                log::debug!("Handling XfrBlock - processing APDU");
                // Extract APDU from CCID message (skip 10-byte header)
                if data.len() <= 10 {
                    log::debug!("XfrBlock: no APDU data");
                    let header = CcidMessageHeader::new(
                        RDR_TO_PC_DATA_BLOCK,
                        0, // dwLength = 0
                        slot,
                        seq,
                        STATUS_COMMAND_FAILED, // Command failed
                        0x67,                  // Wrong length error
                        0,                     // bChainParameter = 0
                    );
                    let header_bytes = header.as_bytes();
                    response_buf[..10].copy_from_slice(&header_bytes);
                    return Some(10);
                }

                let apdu_data = &data[10..];
                log::debug!("Processing APDU: {} bytes", apdu_data.len());

                // Route APDU through the router
                let mut apdu_response_buf = [0u8; 500]; // Buffer for router response
                let response_len = self
                    .state
                    .router
                    .parse_then_route(apdu_data, &mut apdu_response_buf);
                log::debug!("Router returned: {} bytes", response_len);

                if response_len > 490 {
                    log::debug!(
                        "APDU response approaching buffer limit: {}/500 bytes",
                        response_len
                    );
                }

                // Wrap APDU response in CCID message
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_DATA_BLOCK,
                    response_len as u32, // dwLength = APDU response length
                    slot,
                    seq,
                    STATUS_ICC_PRESENT_ACTIVE, // bStatus = 0x00 (card present, command OK)
                    0,                         // bError = 0 (success)
                    0,                         // bChainParameter = 0
                );
                let header_bytes = header.as_bytes();
                response_buf[..10].copy_from_slice(&header_bytes);
                response_buf[10..10 + response_len]
                    .copy_from_slice(&apdu_response_buf[..response_len]);
                Some(10 + response_len)
            }

            PC_TO_RDR_GET_PARAMETERS => {
                log::debug!("Handling GetParameters");
                // Return basic T=1 protocol parameters
                let params = [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]; // Basic T=1 parameters
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_PARAMETERS,
                    params.len() as u32, // dwLength = parameter length
                    slot,
                    seq,
                    STATUS_ICC_PRESENT_ACTIVE, // bStatus = 0x00 (card present, command OK)
                    0,                         // bError = 0 (success)
                    0,                         // bProtocolNum = 0 (T=0)
                );
                let header_bytes = header.as_bytes();
                response_buf[..10].copy_from_slice(&header_bytes);
                response_buf[10..10 + params.len()].copy_from_slice(&params);
                Some(10 + params.len())
            }

            PC_TO_RDR_SET_PARAMETERS | PC_TO_RDR_RESET_PARAMETERS => {
                log::debug!("Handling Set/ResetParameters");
                // Accept parameters - return success with current parameters
                let params = [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]; // Basic T=1 parameters
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_PARAMETERS,
                    params.len() as u32, // dwLength = parameter length
                    slot,
                    seq,
                    STATUS_ICC_PRESENT_ACTIVE, // bStatus = 0x00 (card present, command OK)
                    0,                         // bError = 0 (success)
                    0,                         // bProtocolNum = 0 (T=0)
                );
                let header_bytes = header.as_bytes();
                response_buf[..10].copy_from_slice(&header_bytes);
                response_buf[10..10 + params.len()].copy_from_slice(&params);
                Some(10 + params.len())
            }

            _ => {
                log::debug!("Unknown CCID command: 0x{:02X}", message_type);
                // Unknown command - respond with slot status showing card present
                let header = CcidMessageHeader::new(
                    RDR_TO_PC_SLOT_STATUS,
                    0, // dwLength = 0
                    slot,
                    seq,
                    STATUS_ICC_PRESENT_ACTIVE, // bStatus = 0x00 (card present)
                    0,                         // bError = 0
                    0,                         // bClockStatus = 0
                );
                let header_bytes = header.as_bytes();
                response_buf[..10].copy_from_slice(&header_bytes);
                Some(10)
            }
        }
    }
}

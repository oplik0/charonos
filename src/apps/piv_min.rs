use embassy_sync::blocking_mutex::CriticalSectionMutex;

use crate::iso7816::{CardApp, CommandApdu, ResponseWriter, StatusWord};

// PIV Application Identifier as defined in NIST SP 800-73-4
// This uniquely identifies the PIV application on a smart card
pub const PIV_AID: [u8; 11] = [
    0xA0, 0x00, 0x00, 0x03, 0x08, 0x00, 0x00, 0x10, 0x00, 0x01, 0x00,
];

// PIV RID (Resource Identifier) - first 5 bytes of AID (NIST SP 800-73-4)
const PIV_RID: [u8; 5] = [0xA0, 0x00, 0x00, 0x03, 0x08];

// ISO 7816-4 instruction codes for APDU commands
const INS_SELECT: u8 = 0xA4; // Select file/application command
const INS_GET_DATA: u8 = 0xCB; // Retrieve data from the card
const INS_VERIFY: u8 = 0x20; // PIN verification command
const INS_GENERAL_AUTH: u8 = 0x87; // General authenticate command

// SELECT command parameters (ISO 7816-4)
const SELECT_P1_BY_DF_NAME: u8 = 0x04; // P1: Select by Dedicated File (DF) name/AID
const SELECT_P2_FIRST_OR_ONLY: u8 = 0x00; // P2: Select first or only occurrence

// VERIFY command parameters (NIST SP 800-73-4)
const VERIFY_P1_LOGOUT: u8 = 0xFF; // P1: Reset authentication state
const VERIFY_P2_PIV_PIN: u8 = 0x80; // P2: PIV Application PIN reference

// PIV Data Object tags (NIST SP 800-73-4 Part 1, Section 3)
const TAG_DISCOVERY_OBJECT: u8 = 0x7E; // Discovery Object container

// PIV Object Identifiers for GET DATA (NIST SP 800-73-4)
const PIV_OBJ_DISCOVERY: [u8; 3] = [0x5F, 0xC1, 0x7E]; // Discovery Object
const PIV_OBJ_CARD_HOLDER_UID: [u8; 3] = [0x5F, 0xC1, 0x02]; // Card Holder Unique Identifier
const PIV_OBJ_CARD_AUTH_CERT: [u8; 3] = [0x5F, 0xC1, 0x05]; // Card Authentication Certificate

// GET DATA command structure tag
const TAG_GET_DATA_QUERY: u8 = 0x5C; // Data field tag for GET DATA

// Response data container tags
const TAG_RESPONSE_DATA: u8 = 0x53; // PIV data object response container

// PIN retry counter limits
const PIN_MAX_RETRIES: u8 = 3;

/// Pre-constructed Discovery Object (NIST SP 800-73-4 Part 1, Section 3.1.1)
/// Contains PIV AID and PIN usage policy
const DISCOVERY_OBJECT: &[u8] = &[
    TAG_DISCOVERY_OBJECT,
    0x12, // Discovery Object tag + length (18 bytes)
    0x4F,
    0x0B, // AID tag + length (11 bytes)
    0xA0,
    0x00,
    0x00,
    0x03,
    0x08,
    0x00,
    0x00,
    0x10,
    0x00,
    0x01,
    0x00, // PIV AID
    0x5F,
    0x2F,
    0x02, // PIN Usage Policy tag + length (2 bytes)
    0x40,
    0x00, // PIN required for some operations
];

const APP_NAME: &[u8; 11] = b"PIV MinCard";
const APP_URI: &[u8; 11] = b"urn:piv:min";

/// Pre-constructed Enhanced Application Property Template for SELECT response
/// Contains AID, RID, application label, and URL (NIST SP 800-73-4)
const APPLICATION_PROPERTY_TEMPLATE: &[u8] = &[
    0x61,
    0x32, // Application Property Template tag + length (50 bytes)
    0x4F,
    0x0B, // Application Identifier tag + length (11 bytes)
    0xA0,
    0x00,
    0x00,
    0x03,
    0x08,
    0x00,
    0x00,
    0x10,
    0x00,
    0x01,
    0x00, // PIV AID
    0x79,
    0x07, // Coexistent Tag Allocation Authority tag + length (7 bytes)
    0x4F,
    0x05, // AID tag + length (5 bytes) - contains RID
    PIV_RID[0],
    PIV_RID[1],
    PIV_RID[2],
    PIV_RID[3],
    PIV_RID[4], // PIV RID
    0x50,
    0x0C, // Application Label tag + length (12 bytes)
    // Human-readable application name
    APP_NAME[0],
    APP_NAME[1],
    APP_NAME[2],
    APP_NAME[3],
    APP_NAME[4],
    APP_NAME[5],
    APP_NAME[6],
    APP_NAME[7],
    APP_NAME[8],
    APP_NAME[9],
    APP_NAME[10],
    0x5F,
    0x50,
    0x0C, // Application Card Holder Unique Identifier tag + length (12 bytes)
    // Minimal PIV card URI
    APP_URI[0],
    APP_URI[1],
    APP_URI[2],
    APP_URI[3],
    APP_URI[4],
    APP_URI[5],
    APP_URI[6],
    APP_URI[7],
    APP_URI[8],
    APP_URI[9],
    APP_URI[10],
    0xAC,
    0x03, // Cryptographic Algorithm Identifier Template tag + length (3 bytes)
    0x80,
    0x01,
    0x07, // Algorithm reference: RSA 2048 (0x07)
];

/// Minimal empty PIV data object template for unsupported objects
const EMPTY_PIV_OBJECT: &[u8] = &[
    TAG_RESPONSE_DATA,
    0x00, // Response data container, empty (0 length)
];

#[derive(Debug)]
pub struct PivState {
    selected: bool,          // Whether PIV application is selected
    pin_verified: bool,      // Whether PIN has been successfully verified
    pin_tries_remaining: u8, // Number of PIN verification attempts remaining
}

impl PivState {
    const fn default() -> Self {
        Self {
            selected: false,
            pin_verified: false,
            pin_tries_remaining: PIN_MAX_RETRIES,
        }
    }
}

pub struct PivMinimal {
    state: PivState,
}

impl PivMinimal {
    pub const fn new() -> Self {
        Self {
            state: PivState::default(),
        }
    }

    fn handle_reset(&mut self) {
        self.state = PivState::default();
    }

    /// Handle SELECT command - select PIV application by AID
    fn handle_select(&mut self, apdu: CommandApdu<'_>, out: &mut [u8]) -> usize {
        let mut w = ResponseWriter::new(out);

        // Validate SELECT parameters (NIST SP 800-73-4 Part 2, Section 3.1.1)
        let is_valid_select = apdu.p1 == SELECT_P1_BY_DF_NAME
            && (apdu.p2 == SELECT_P2_FIRST_OR_ONLY || apdu.p2 == 0x0C)
            && *apdu.data == PIV_AID[..=8];

        log::debug!("PIV: Handling SELECT command: {:?}", apdu);
        if !is_valid_select {
            return w.finish(StatusWord::FILE_NOT_FOUND);
        }

        // Application successfully selected
        self.state.selected = true;

        // Copy pre-built Application Property Template to response
        if let Err(()) = w.push(APPLICATION_PROPERTY_TEMPLATE).and_then(|()| {
            w.push(&[
                0x90, // SW1: Success
                0x00, // SW2: Success
            ])
        }) {
            w.finish(StatusWord::EXEC_ERROR_MEMORY_FAILURE)
        } else {
            w.finish(StatusWord::OK)
        }
    }

    /// Handle GET DATA command - retrieve PIV data objects
    fn handle_get_data(&mut self, apdu: CommandApdu<'_>, out: &mut [u8]) -> usize {
        let mut w = ResponseWriter::new(out);

        // Parse GET DATA command structure: 5C <length> <object_id>
        if apdu.data.len() < 2 || apdu.data[0] != TAG_GET_DATA_QUERY {
            return w.finish(StatusWord::WRONG_LENGTH);
        }

        let tag_length = apdu.data[1] as usize;
        if apdu.data.len() < 2 + tag_length {
            return w.finish(StatusWord::WRONG_LENGTH);
        }

        let object_id = &apdu.data[2..2 + tag_length];

        // Handle specific PIV data objects (NIST SP 800-73-4 Part 1, Section 3)
        let response_template = match object_id {
            // Discovery Object (mandatory for PIV compliance)
            &[TAG_DISCOVERY_OBJECT] => {
                // Return raw Discovery Object (already properly formatted)
                if let Err(()) = w.push(DISCOVERY_OBJECT).and_then(|()| {
                    w.push(&[
                        0x90, // SW1: Success
                        0x00, // SW2: Success
                    ])
                }) {
                    return w.finish(StatusWord::EXEC_ERROR_MEMORY_FAILURE);
                } else {
                    return w.finish(StatusWord::OK);
                }
            }

            // PIV Object Identifiers (3-byte format: 5F C1 xx)
            obj_id if obj_id.len() == 3 && obj_id.starts_with(&PIV_OBJ_DISCOVERY[0..2]) => {
                const TAG_DISCOVERY: u8 = PIV_OBJ_DISCOVERY[2];
                const TAG_CARD_HOLDER_UID: u8 = PIV_OBJ_CARD_HOLDER_UID[2];
                const TAG_CARD_AUTH_CERT: u8 = PIV_OBJ_CARD_AUTH_CERT[2];
                match obj_id[2] {
                    TAG_DISCOVERY => DISCOVERY_OBJECT,       // Discovery Object
                    TAG_CARD_HOLDER_UID => EMPTY_PIV_OBJECT, // Card Holder Unique Identifier (not implemented)
                    TAG_CARD_AUTH_CERT => EMPTY_PIV_OBJECT, // Card Authentication Certificate (not implemented)
                    _ => return w.finish(StatusWord::DATA_NOT_FOUND),
                }
            }

            // Unknown object identifier
            _ => return w.finish(StatusWord::DATA_NOT_FOUND),
        };

        // For PIV objects (5F C1 xx format), wrap in response container (53 tag)
        if object_id.len() == 3
            && object_id.starts_with(&PIV_OBJ_DISCOVERY[0..2])
            && object_id[2] != PIV_OBJ_DISCOVERY[2]
        {
            if let Err(()) = w.push(response_template).and_then(|()| {
                w.push(&[
                    0x90, // SW1: Success
                    0x00, // SW2: Success
                ])
            }) {
                w.finish(StatusWord::EXEC_ERROR_MEMORY_FAILURE)
            } else {
                w.finish(StatusWord::OK)
            }
        } else {
            w.finish(StatusWord::DATA_NOT_FOUND)
        }
    }

    /// Handle VERIFY command - PIN verification and logout
    fn handle_verify(&mut self, apdu: CommandApdu<'_>, out: &mut [u8]) -> usize {
        let w = ResponseWriter::new(out);

        // Handle logout command (NIST SP 800-73-4 Part 2, Section 3.2.1)
        if apdu.p1 == VERIFY_P1_LOGOUT {
            self.state.pin_verified = false;
            return w.finish(StatusWord::OK);
        }

        // Validate PIN reference (P2 must be 0x80 for PIV PIN)
        if apdu.p2 != VERIFY_P2_PIV_PIN {
            return w.finish(StatusWord::WRONG_P1P2);
        }

        // Check if PIN is blocked (no retries remaining)
        if self.state.pin_tries_remaining == 0 {
            return w.finish(StatusWord::SECURITY_STATUS_NOT_SAT);
        }

        // For this minimal implementation, accept any non-empty PIN as correct
        // In a real implementation, this would verify against stored PIN
        if !apdu.data.is_empty() {
            // PIN verification successful
            self.state.pin_verified = true;
            self.state.pin_tries_remaining = PIN_MAX_RETRIES; // Reset retry counter
            w.finish(StatusWord::OK)
        } else {
            // PIN verification failed
            self.state.pin_tries_remaining = self.state.pin_tries_remaining.saturating_sub(1);

            if self.state.pin_tries_remaining == 0 {
                // PIN blocked
                w.finish(StatusWord::SECURITY_STATUS_NOT_SAT)
            } else {
                // Return 63Cx where x = remaining attempts (ISO 7816-4)
                let sw = 0x63C0 | (self.state.pin_tries_remaining as u16);
                w.finish(StatusWord(sw))
            }
        }
    }

    /// Main APDU command dispatcher
    fn handle_apdu(&mut self, apdu: CommandApdu<'_>, out: &mut [u8]) -> usize {
        // SELECT can always be processed (even when not selected)
        let is_select_by_aid = apdu.ins == INS_SELECT && apdu.p1 == 0x04;
        let p2_ok = apdu.p2 == 0x00 || apdu.p2 == 0x0C;
        let aid_ok = *apdu.data == PIV_AID[..=8];
        if apdu.ins == INS_SELECT || is_select_by_aid && p2_ok && aid_ok {
            log::info!("Handling select PIV request");
            return self.handle_select(apdu, out);
        }

        // All other commands require PIV application to be selected first
        if !self.state.selected {
            return ResponseWriter::new(out).finish(StatusWord::FILE_NOT_FOUND);
        }

        // Dispatch to appropriate command handler
        match apdu.ins {
            INS_GET_DATA => self.handle_get_data(apdu, out),
            INS_VERIFY => self.handle_verify(apdu, out),
            INS_GENERAL_AUTH => ResponseWriter::new(out).finish(StatusWord::FUNC_NOT_SUPPORTED),
            _ => ResponseWriter::new(out).finish(StatusWord::INS_NOT_SUPPORTED),
        }
    }
}

impl CardApp for CriticalSectionMutex<PivMinimal> {
    fn handle(&self, apdu: CommandApdu<'_>, out: &mut [u8]) -> usize {
        // Safety: This is safe because we're holding the mutex lock for the duration of the call
        unsafe { self.lock_mut(|piv| piv.handle_apdu(apdu, out)) }
    }

    fn aid(&self) -> &'static [u8] {
        &PIV_AID
    }

    fn on_reset(&self) {
        unsafe { self.lock_mut(|piv| piv.handle_reset()) }
    }
}

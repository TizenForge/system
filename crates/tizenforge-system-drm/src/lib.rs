//! The protocol and the client of the DRM service, the app `<prefix>.system.root.drm`.
//!
//! One connection is one DRM session. The service calls the content decryption module of the TV. Encrypted packets go to
//! the service, and only a number of the decrypted packet in the TrustZone comes back. No process can read the keys or
//! the decrypted data.
//!
//! A frame is the length of the rest (`u32`, little endian), one byte for the kind and the payload.

mod client;
mod wire;

pub use client::{Error, Event, Hdcp, KeyRequest, Session, supported};
pub use wire::{MAX_FRAME, Reader, Writer, read_frame, write_frame};

use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::SocketAddr;

/// The requests of a client.
pub mod request {
    pub const SUPPORTED: u8 = 1;
    pub const OPEN: u8 = 2;
    pub const CERTIFICATE: u8 = 3;
    pub const GENERATE: u8 = 4;
    pub const UPDATE: u8 = 5;
    pub const KEYS: u8 = 6;
    pub const DECRYPT: u8 = 7;
    pub const HDCP: u8 = 8;
}

/// The frames of the service. Each request has one `REPLY`. The events can come at any time.
pub mod answer {
    pub const REPLY: u8 = 0x80;
    pub const MESSAGE: u8 = 0x81;
    pub const KEYS_CHANGED: u8 = 0x82;
}

/// The codes of a reply. A positive code comes from the content decryption module.
pub mod code {
    pub const OK: i32 = 0;
    /// The decryptor is busy. Give the packet again later.
    pub const BUSY: i32 = -1;
    /// The session has no usable key for the packet.
    pub const NO_KEY: i32 = -2;
    pub const BAD_REQUEST: i32 = -3;
    pub const UNAVAILABLE: i32 = -4;
    /// The license does not permit the output, for example because of HDCP.
    pub const OUTPUT_NOT_ALLOWED: i32 = -5;
}

/// The key systems of the TV.
pub mod key_system {
    pub const WIDEVINE: &str = "com.widevine.alpha";
    pub const PLAYREADY: &str = "com.microsoft.playready";
    pub const CLEARKEY: &str = "org.w3.clearkey";
}

/// The type of the init data, as in Encrypted Media Extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum InitData {
    Cenc = 0,
    KeyIds = 1,
    WebM = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyStatus {
    Usable = 0,
    Expired = 1,
    OutputNotAllowed = 2,
    Pending = 3,
    InternalError = 4,
    Released = 5,
}

impl KeyStatus {
    pub fn from_raw(raw: u8) -> KeyStatus {
        match raw {
            0 => KeyStatus::Usable,
            1 => KeyStatus::Expired,
            2 => KeyStatus::OutputNotAllowed,
            3 => KeyStatus::Pending,
            5 => KeyStatus::Released,
            _ => KeyStatus::InternalError,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub id: Vec<u8>,
    pub status: KeyStatus,
}

/// Some clear bytes, then some encrypted bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subsample {
    pub clear: u32,
    pub encrypted: u32,
}

/// An encrypted packet in AES-CTR mode (`cenc`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet<'a> {
    pub key_id: [u8; 16],
    pub iv: [u8; 16],
    /// The sum of the sizes must be the size of the data.
    pub subsamples: Vec<Subsample>,
    pub data: &'a [u8],
}

impl<'a> Packet<'a> {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer::with_capacity(40 + self.subsamples.len() * 8 + self.data.len());
        out.raw(&self.key_id).raw(&self.iv).u32(self.subsamples.len() as u32);
        for s in &self.subsamples {
            out.u32(s.clear).u32(s.encrypted);
        }
        out.raw(self.data);
        out.finish()
    }

    /// Gives `None` for a malformed packet. The sizes go to a library of the TV, so they must be correct.
    pub fn decode(payload: &'a [u8]) -> Option<Packet<'a>> {
        let mut reader = Reader::new(payload);
        let key_id = reader.array()?;
        let iv = reader.array()?;
        let count = reader.u32()? as usize;
        if count == 0 || count > payload.len() / 8 {
            return None;
        }
        let mut total = 0u64;
        let mut subsamples = Vec::with_capacity(count);
        for _ in 0..count {
            let s = Subsample { clear: reader.u32()?, encrypted: reader.u32()? };
            total += u64::from(s.clear) + u64::from(s.encrypted);
            subsamples.push(s);
        }
        let data = reader.rest();
        (total == data.len() as u64 && !data.is_empty()).then_some(Packet { key_id, iv, subsamples, data })
    }
}

/// A decrypted packet in the TrustZone. The owner must give it to a player or free it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decrypted {
    pub handle: u32,
    pub size: u32,
}

/// The application ID of the service of a prefix.
pub fn service_id(prefix: &str) -> String {
    format!("{prefix}.system.root.drm")
}

/// The address of the service, an abstract socket.
pub fn address(prefix: &str) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(format!("{prefix}.system.drm"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_goes_through_the_wire() {
        let packet = Packet {
            key_id: [7; 16],
            iv: [9; 16],
            subsamples: vec![Subsample { clear: 2, encrypted: 3 }, Subsample { clear: 1, encrypted: 0 }],
            data: &[1, 2, 3, 4, 5, 6],
        };
        assert_eq!(Packet::decode(&packet.encode()), Some(packet));
    }

    #[test]
    fn a_packet_with_wrong_sizes_is_refused() {
        let good = Packet { key_id: [0; 16], iv: [0; 16], subsamples: vec![Subsample { clear: 1, encrypted: 3 }], data: &[0; 4] };
        for (subsamples, data) in [
            (vec![], &[0; 4][..]),
            (vec![Subsample { clear: 2, encrypted: 3 }], &[0; 4][..]),
            (vec![Subsample { clear: u32::MAX, encrypted: 5 }], &[0; 4][..]),
            (vec![Subsample { clear: 0, encrypted: 0 }], &[][..]),
        ] {
            assert_eq!(Packet::decode(&Packet { subsamples, data, ..good.clone() }.encode()), None);
        }
        let encoded = good.encode();
        for end in 0..encoded.len() {
            assert_eq!(Packet::decode(&encoded[..end]), None);
        }
        let mut huge = encoded.clone();
        huge[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Packet::decode(&huge), None);
    }
}

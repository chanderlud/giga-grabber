//! MEGA's file checksum, called the condensed MAC in its white paper.
//!
//! A file is split into chunks of 128 KiB, 256 KiB and so on up to 1 MiB. Each
//! chunk gets an AES-CBC-MAC, and the chunk MACs are folded into the 8 bytes
//! stored in the file's key.

use aes::Aes128;
use cbc::Encryptor;
use cipher::{Block, BlockCipherEncrypt, BlockModeEncrypt, KeyInit, KeyIvInit};
use std::io::{self, Read};
use tokio_util::sync::CancellationToken;

const BLOCK_LENGTH: usize = 16;
const CHUNK_STEP: usize = 128 * 1024;
const MAX_CHUNK_LENGTH: usize = 1024 * 1024;
/// Limits from MEGA's own search for uploads with an incomplete MAC.
const MAX_CHUNKS_AFTER_GAP_START: usize = 96;
const MAX_GAP_LENGTH: usize = 64;

type ChunkMac = [u8; BLOCK_LENGTH];

/// The chunk MACs of a decrypted file, ready to compare with the MAC in its key.
pub(super) struct FileMac {
    cipher: Aes128,
    chunk_macs: Vec<ChunkMac>,
}

impl FileMac {
    /// Reads a whole file. Returns an `Interrupted` error when `stop` is cancelled.
    pub(super) fn read(
        file: impl Read,
        key: &[u8; 16],
        nonce: &[u8; 8],
        stop: &CancellationToken,
    ) -> io::Result<Self> {
        Ok(Self {
            cipher: Aes128::new(key.into()),
            chunk_macs: chunk_macs(file, key, nonce, stop)?,
        })
    }

    pub(super) fn value(&self) -> [u8; 8] {
        condense(fold(&self.cipher, [0; BLOCK_LENGTH], &self.chunk_macs))
    }

    pub(super) fn matches(&self, expected: &[u8; 8]) -> bool {
        self.value() == *expected
            || matches_with_missing_chunks(&self.cipher, &self.chunk_macs, expected)
    }
}

fn chunk_macs(
    mut file: impl Read,
    key: &[u8; 16],
    nonce: &[u8; 8],
    stop: &CancellationToken,
) -> io::Result<Vec<ChunkMac>> {
    let mut iv = [0; BLOCK_LENGTH];
    iv[..8].copy_from_slice(nonce);
    iv[8..].copy_from_slice(nonce);

    let mut macs = Vec::new();
    let mut buffer = Vec::with_capacity(MAX_CHUNK_LENGTH);
    let mut chunk_length = 0;
    loop {
        if stop.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        chunk_length = (chunk_length + CHUNK_STEP).min(MAX_CHUNK_LENGTH);
        buffer.clear();
        file.by_ref()
            .take(chunk_length as u64)
            .read_to_end(&mut buffer)?;
        if buffer.is_empty() {
            return Ok(macs);
        }

        // The last block is padded with zeros.
        buffer.resize(buffer.len().next_multiple_of(BLOCK_LENGTH), 0);
        let (blocks, _) = Block::<Aes128>::slice_as_chunks_mut(&mut buffer);
        Encryptor::<Aes128>::new(key.into(), &iv.into()).encrypt_blocks(blocks);
        macs.push(blocks[blocks.len() - 1].into());
    }
}

fn fold(cipher: &Aes128, start: ChunkMac, chunk_macs: &[ChunkMac]) -> ChunkMac {
    let mut state = start;
    for chunk_mac in chunk_macs {
        for (byte, chunk_byte) in state.iter_mut().zip(chunk_mac) {
            *byte ^= chunk_byte;
        }
        cipher.encrypt_block((&mut state).into());
    }
    state
}

fn condense(state: ChunkMac) -> [u8; 8] {
    std::array::from_fn(|index| {
        // Bytes 0-3 come from words 0 and 1, bytes 4-7 from words 2 and 3.
        let word_start = if index < 4 { 0 } else { 4 };
        state[word_start + index] ^ state[word_start + index + 4]
    })
}

/// Accepts intact files whose stored MAC skips some chunks near the end.
///
/// An old bug in MEGA's upload code produced such MACs. MEGA's SDK accepts
/// them too, in `TransferSlot::checkMetaMacWithMissingLateEntries`. At least one
/// chunk must be covered, because a MAC over nothing would match any file.
fn matches_with_missing_chunks(
    cipher: &Aes128,
    chunk_macs: &[ChunkMac],
    expected: &[u8; 8],
) -> bool {
    let first_start = chunk_macs.len().saturating_sub(MAX_CHUNKS_AFTER_GAP_START);
    let mut before_gap = fold(cipher, [0; BLOCK_LENGTH], &chunk_macs[..first_start]);

    for gap_start in first_start..chunk_macs.len() {
        let longest_gap = MAX_GAP_LENGTH.min(chunk_macs.len() - gap_start);
        let found = (1..=longest_gap)
            .filter(|gap_length| *gap_length < chunk_macs.len())
            .any(|gap_length| {
                let after_gap = &chunk_macs[gap_start + gap_length..];
                condense(fold(cipher, before_gap, after_gap)) == *expected
            });
        if found {
            return true;
        }
        before_gap = fold(cipher, before_gap, &chunk_macs[gap_start..=gap_start]);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    const NONCE: [u8; 8] = [100, 101, 102, 103, 104, 105, 106, 107];

    fn contents(length: usize) -> Vec<u8> {
        (0..length)
            .map(|index| (index * 7 + index / 251) as u8)
            .collect()
    }

    fn is_valid(contents: &[u8], expected: &[u8; 8]) -> bool {
        file_mac(contents).matches(expected)
    }

    fn file_mac(contents: &[u8]) -> FileMac {
        FileMac::read(contents, &KEY, &NONCE, &CancellationToken::new()).expect("read contents")
    }

    /// Calculated with a separate Python implementation that was first checked
    /// against the public files used by MEGA's own command line tests.
    #[test]
    fn matches_an_independent_implementation_around_block_and_chunk_edges() {
        let vectors: [(usize, u64); 12] = [
            (0, 0x0000000000000000),
            (1, 0x4b74d264404c4729),
            (15, 0xe653f9442dc33e82),
            (16, 0x270c07f4bce2b5ab),
            (17, 0x016924816a8f9668),
            (131_071, 0x4be124fd36ffc427),
            (131_072, 0x9f7c1e79966f614e),
            (131_073, 0xec0d46b292f4af0a),
            (393_216, 0xf0a176038980a6dd),
            (4_718_592, 0x3ea934dc09114cc7),
            (4_718_593, 0xe2517fa05c3114df),
            (6_000_000, 0x50ee04a4c4eaba57),
        ];
        for (length, expected) in vectors {
            assert!(
                is_valid(&contents(length), &expected.to_be_bytes()),
                "wrong MAC for {length} bytes"
            );
        }
    }

    #[test]
    fn one_changed_bit_or_a_missing_byte_is_detected() {
        let original = contents(6_000_000);
        let mac = file_mac(&original).value();
        for position in [0, 131_072, 5_999_999] {
            let mut damaged = original.clone();
            damaged[position] ^= 1;
            assert!(!is_valid(&damaged, &mac), "missed change at {position}");
        }
        assert!(!is_valid(&original[..5_999_999], &mac));
    }

    #[test]
    fn accepts_a_mac_that_skips_chunks_near_the_end() {
        let original = contents(6_000_000);
        let FileMac { cipher, chunk_macs } = file_mac(&original);
        assert_eq!(chunk_macs.len(), 10);

        for gap in [9..10, 7..9, 0..9] {
            let mut covered = chunk_macs.clone();
            covered.drain(gap.clone());
            let expected = condense(fold(&cipher, [0; BLOCK_LENGTH], &covered));
            assert!(is_valid(&original, &expected), "rejected gap {gap:?}");
        }
        // A MAC that covers no chunk says nothing about the file.
        assert!(!is_valid(&original, &[0; 8]));
    }

    #[test]
    fn stops_when_cancelled() {
        let stop = CancellationToken::new();
        stop.cancel();
        let result = FileMac::read(&contents(1)[..], &KEY, &NONCE, &stop);
        assert!(result.is_err_and(|error| error.kind() == io::ErrorKind::Interrupted));
    }
}

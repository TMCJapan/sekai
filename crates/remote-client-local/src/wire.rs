//! Wire types for the remote sync protocol (ADR-0041): the ref
//! advertisement and the typed binary object stream.

use std::str::FromStr as _;

use sekai_anvil::Chunk;
use sekai_remote_client::{RemoteObject, RemoteRef};
use sekai_storage::{DimNode, RegionNode, RootNode, commit_hash};
use sekai_util::{
    ChunkHash, Commit, CommitId, DimHash, Ref, RefName, RegionHash, RegionKind, RootHash,
};
use serde::Deserialize;

/// Largest single object payload accepted from a remote.
const MAX_OBJECT_LEN: u64 = 512 * 1024 * 1024;

/// Internal wire decoding failure; the caller attaches the operation.
pub(crate) type WireError = String;

/// Object-record kind bytes in the fetch object stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordKind {
    /// Push-only command record; never valid in a fetch response.
    Commands,
    /// A captured chunk payload keyed by its normalized chunk hash.
    Blob,
    /// A root snapshot-tree node.
    Root,
    /// A dimension snapshot-tree node.
    Dim,
    /// A region snapshot-tree node.
    Region,
    /// A commit record.
    Commit,
}

impl RecordKind {
    fn from_byte(byte: u8) -> Result<Self, WireError> {
        match byte {
            0 => Ok(Self::Commands),
            1 => Ok(Self::Blob),
            2 => Ok(Self::Root),
            3 => Ok(Self::Dim),
            4 => Ok(Self::Region),
            5 => Ok(Self::Commit),
            other => Err(format!("unknown object stream record kind {other}")),
        }
    }
}

/// One length-prefixed record borrowed from an object stream.
pub(crate) struct Record<'a> {
    /// Record kind.
    pub(crate) kind: RecordKind,
    /// Content hash (raw 32 bytes).
    pub(crate) hash: [u8; 32],
    /// Record payload.
    pub(crate) payload: &'a [u8],
}

/// Cursor over an object-stream body.
pub(crate) struct ObjectReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> ObjectReader<'a> {
    /// Start reading `bytes`.
    pub(crate) const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    /// Read the next complete record, or `None` at the end.
    pub(crate) fn next_record(&mut self) -> Result<Option<Record<'a>>, WireError> {
        const HEADER_LEN: usize = 1 + 32 + 8;
        if self.offset == self.bytes.len() {
            return Ok(None);
        }
        let remaining = self.bytes.len() - self.offset;
        if remaining < HEADER_LEN {
            return Err(format!(
                "truncated object stream header: {remaining} bytes remain, expected {HEADER_LEN}"
            ));
        }
        let header = &self.bytes[self.offset..self.offset + HEADER_LEN];
        let kind = RecordKind::from_byte(header[0])?;
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&header[1..33]);
        let mut len_bytes = [0u8; 8];
        len_bytes.copy_from_slice(&header[33..41]);
        let len = u64::from_be_bytes(len_bytes);
        if len > MAX_OBJECT_LEN {
            return Err(format!(
                "object payload too large: {len} bytes exceeds cap {MAX_OBJECT_LEN}"
            ));
        }
        let len =
            usize::try_from(len).map_err(|_| String::from("object payload length overflow"))?;
        let start = self.offset + HEADER_LEN;
        let end = start
            .checked_add(len)
            .ok_or_else(|| String::from("object stream offset overflow"))?;
        if end > self.bytes.len() {
            return Err(format!(
                "truncated object payload: need {len} bytes, only {} remain",
                self.bytes.len() - start
            ));
        }
        self.offset = end;
        Ok(Some(Record {
            kind,
            hash,
            payload: &self.bytes[start..end],
        }))
    }
}

/// Raw advertisement envelope.
#[derive(Debug, Deserialize)]
pub(crate) struct Advertisement {
    #[serde(default)]
    protocol: Option<u32>,
    #[serde(default)]
    hash: Option<String>,
    #[serde(default)]
    active: Option<String>,
    #[serde(default)]
    refs: Vec<RawRef>,
}

/// Raw advertised ref entry.
#[derive(Debug, Deserialize)]
struct RawRef {
    name: String,
    commit: String,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    kind: Option<String>,
}

/// Validate and normalize an advertisement.
pub(crate) fn parse_advertisement(
    advertisement: Advertisement,
) -> Result<Vec<RemoteRef>, WireError> {
    if let Some(protocol) = advertisement.protocol
        && protocol != 1
    {
        return Err(format!(
            "unsupported remote protocol {protocol}; this client speaks protocol 1"
        ));
    }
    if let Some(hash) = advertisement.hash.as_deref()
        && hash != "blake3-256"
    {
        return Err(format!("unsupported remote hash algorithm {hash:?}"));
    }
    let mut refs = Vec::with_capacity(advertisement.refs.len());
    for raw in advertisement.refs {
        let name = normalize_ref_name(
            &raw.name,
            raw.kind.as_deref(),
            advertisement.active.as_deref(),
            raw.active,
        )
        .map_err(|message| format!("invalid advertised ref name {:?}: {message}", raw.name))?;
        let commit = CommitId::from_str(&raw.commit).map_err(|err| {
            format!(
                "invalid commit id {:?} for advertised ref {name}: {err}",
                raw.commit
            )
        })?;
        refs.push(RemoteRef {
            name,
            commit,
            active: raw.active,
        });
    }
    Ok(refs)
}

fn normalize_ref_name(
    raw: &str,
    kind: Option<&str>,
    advertisement_active: Option<&str>,
    entry_active: bool,
) -> Result<Ref, WireError> {
    let _ = (advertisement_active, entry_active);
    if let Ok(full) = Ref::from_full(raw) {
        return Ok(full);
    }
    if let Some(rest) = raw.strip_prefix("heads/") {
        return RefName::parse(rest)
            .map(Ref::branch)
            .map_err(|err| err.to_string());
    }
    if let Some(rest) = raw.strip_prefix("tags/") {
        return RefName::parse(rest)
            .map(Ref::tag)
            .map_err(|err| err.to_string());
    }
    if let Some(rest) = raw.strip_prefix("remotes/") {
        return RefName::parse(rest)
            .map(Ref::remote)
            .map_err(|err| err.to_string());
    }
    let short = RefName::parse(raw).map_err(|err| err.to_string())?;
    let kind = kind.map(str::to_ascii_lowercase);
    let is_tag = matches!(kind.as_deref(), Some("tag" | "tags"));
    // A short advertisement name defaults to a branch: the active ref in
    // the ADR example is spelled `main`, and hosted refs that carry tags
    // spell them fully (`refs/tags/v1`).
    if is_tag {
        Ok(Ref::tag(short))
    } else if matches!(kind.as_deref(), Some("remote" | "remotes")) {
        Ok(Ref::remote(short))
    } else {
        Ok(Ref::branch(short))
    }
}

/// Verify a commit record payload: the canonical preimage after the
/// commit domain tag.
pub(crate) fn decode_commit(hash: [u8; 32], payload: &[u8]) -> Result<Commit, WireError> {
    const FIXED_LEN: usize = 8 + 8 + 32;
    if payload.len() < FIXED_LEN {
        return Err(format!(
            "commit record is too short: {} bytes, expected at least {FIXED_LEN}",
            payload.len()
        ));
    }
    let mut count_bytes = [0u8; 8];
    count_bytes.copy_from_slice(&payload[..8]);
    let count = u64::from_be_bytes(count_bytes);
    let count = usize::try_from(count).map_err(|_| String::from("commit parent count overflow"))?;
    let parents_len = count
        .checked_mul(32)
        .ok_or_else(|| String::from("commit parent list overflow"))?;
    let expected = 8usize
        .checked_add(parents_len)
        .and_then(|len| len.checked_add(8))
        .and_then(|len| len.checked_add(32))
        .ok_or_else(|| String::from("commit payload length overflow"))?;
    if payload.len() != expected {
        return Err(format!(
            "commit record has {} bytes, expected {expected} for {count} parents",
            payload.len()
        ));
    }
    let mut parents = Vec::with_capacity(count);
    let mut offset = 8;
    for bytes in payload[offset..offset + parents_len].as_chunks::<32>().0 {
        parents.push(CommitId(*bytes));
    }
    offset += parents_len;
    let mut time_bytes = [0u8; 8];
    time_bytes.copy_from_slice(&payload[offset..offset + 8]);
    let created_at_ms = u64::from_be_bytes(time_bytes);
    offset += 8;
    let mut root_bytes = [0u8; 32];
    root_bytes.copy_from_slice(&payload[offset..offset + 32]);
    let root = RootHash::new(root_bytes);
    let derived = commit_hash(&parents, created_at_ms, root);
    let id = CommitId(hash);
    if derived != id {
        return Err(format!(
            "commit {id} does not match its content hash {derived}"
        ));
    }
    Ok(Commit::new(id, created_at_ms, parents, root))
}

/// Verify a root node record.
pub(crate) fn decode_root(hash: [u8; 32], payload: &[u8]) -> Result<RootHash, WireError> {
    let expected = RootHash::new(hash);
    RootNode::decode(payload, expected)
        .map_err(|err| format!("invalid root tree node {expected}: {err}"))?;
    Ok(expected)
}

/// Verify a dimension node record.
pub(crate) fn decode_dim(hash: [u8; 32], payload: &[u8]) -> Result<DimHash, WireError> {
    let expected = DimHash::new(hash);
    DimNode::decode(payload, expected)
        .map_err(|err| format!("invalid dim tree node {expected}: {err}"))?;
    Ok(expected)
}

/// Verify a region node record.
pub(crate) fn decode_region(hash: [u8; 32], payload: &[u8]) -> Result<RegionHash, WireError> {
    let expected = RegionHash::new(hash);
    RegionNode::decode(payload, expected)
        .map_err(|err| format!("invalid region tree node {expected}: {err}"))?;
    Ok(expected)
}

/// Verify a chunk blob against its normalized chunk hash.
///
/// The record stream does not carry the region kind, so the payload is
/// accepted when any legal family's normalization produces the key: the
/// server applies the same rule with the kind it stored under.
pub(crate) fn verify_blob(hash: ChunkHash, payload: &[u8]) -> Result<(), WireError> {
    let mut last_mismatch = None;
    for kind in [RegionKind::Region, RegionKind::Entities, RegionKind::Poi] {
        match Chunk::new(kind, 0, 0, payload).normalized_hash() {
            Ok(actual) if actual == hash => return Ok(()),
            Ok(actual) => last_mismatch = Some(actual),
            Err(_) => {}
        }
    }
    last_mismatch.map_or_else(
        || Err(format!("blob {hash} is not a decodable chunk payload")),
        |actual| Err(format!("blob {hash} normalized to {actual}, not its key")),
    )
}

/// Decode and verify one complete fetch object stream.
pub(crate) fn decode_stream(body: &[u8]) -> Result<Vec<RemoteObject>, WireError> {
    let mut reader = ObjectReader::new(body);
    let mut objects = Vec::new();
    while let Some(record) = reader.next_record()? {
        match record.kind {
            RecordKind::Commands => {
                return Err(String::from(
                    "fetch response carried a push-only commands record",
                ));
            }
            RecordKind::Blob => {
                let hash = ChunkHash::new(record.hash);
                verify_blob(hash, record.payload)?;
                objects.push(RemoteObject::Blob {
                    hash,
                    payload: record.payload.to_vec(),
                });
            }
            RecordKind::Root => {
                let hash = decode_root(record.hash, record.payload)?;
                objects.push(RemoteObject::Root {
                    hash,
                    payload: record.payload.to_vec(),
                });
            }
            RecordKind::Dim => {
                let hash = decode_dim(record.hash, record.payload)?;
                objects.push(RemoteObject::Dim {
                    hash,
                    payload: record.payload.to_vec(),
                });
            }
            RecordKind::Region => {
                let hash = decode_region(record.hash, record.payload)?;
                objects.push(RemoteObject::Region {
                    hash,
                    payload: record.payload.to_vec(),
                });
            }
            RecordKind::Commit => {
                let commit = decode_commit(record.hash, record.payload)?;
                objects.push(RemoteObject::Commit(commit));
            }
        }
    }
    Ok(objects)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sekai_util::hash_bytes;

    #[test]
    fn reads_records_and_rejects_truncation() {
        let mut body = Vec::new();
        body.push(1);
        body.extend_from_slice(&[7u8; 32]);
        body.extend_from_slice(&3u64.to_be_bytes());
        body.extend_from_slice(b"abc");
        let mut reader = ObjectReader::new(&body);
        let record = reader.next_record().unwrap().unwrap();
        assert_eq!(record.kind, RecordKind::Blob);
        assert_eq!(record.hash, [7u8; 32]);
        assert_eq!(record.payload, b"abc");
        assert!(reader.next_record().unwrap().is_none());

        let mut short = body.clone();
        short.pop();
        let mut reader = ObjectReader::new(&short);
        assert!(reader.next_record().is_err());

        let bad_kind = [9u8; 41];
        let mut reader = ObjectReader::new(&bad_kind);
        assert!(reader.next_record().is_err());
    }

    #[test]
    fn decodes_a_canonical_commit_preimage() {
        let root = RootHash::new([3u8; 32]);
        let parent = CommitId([1u8; 32]);
        let id = commit_hash(&[parent], 42, root);
        let mut payload = Vec::new();
        payload.extend_from_slice(&1u64.to_be_bytes());
        payload.extend_from_slice(&parent.0);
        payload.extend_from_slice(&42u64.to_be_bytes());
        payload.extend_from_slice(root.as_bytes());
        let commit = decode_commit(id.0, &payload).unwrap();
        assert_eq!(commit.id, id);
        assert_eq!(commit.parents, [parent]);
        assert_eq!(commit.created_at_ms, 42);
        assert_eq!(commit.root, root);

        let mut wrong = payload.clone();
        wrong[16] ^= 1;
        assert!(decode_commit(id.0, &wrong).is_err());
    }

    #[test]
    fn blob_verification_uses_the_blob_hash_not_raw_bytes() {
        let payload = b"not a chunk";
        let raw = ChunkHash::new(hash_bytes(payload));
        assert!(verify_blob(raw, payload).is_err());
    }
}

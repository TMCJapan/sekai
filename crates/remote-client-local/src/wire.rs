//! Wire types for the remote sync protocol (ADR-0041): the ref
//! advertisement and the typed binary object stream.

use std::str::FromStr as _;

use sekai_anvil::{Chunk, decompress_into};
use sekai_remote_client::{RemoteObject, RemoteRef};
use sekai_storage::{DimNode, RegionNode, RootNode, commit_hash};
use sekai_util::{
    ChunkHash, Commit, CommitId, DimHash, Ref, RefName, RegionHash, RegionKind, RootHash,
    hash_bytes,
};
use serde::Deserialize;

/// Largest single object payload accepted from a remote.
const MAX_OBJECT_LEN: u64 = 512 * 1024 * 1024;

/// Largest complete response body accepted from a remote.
pub(crate) const MAX_RESPONSE_LEN: usize = 1024 * 1024 * 1024;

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

const RECORD_HEADER_LEN: usize = 1 + 32 + 8;

struct RecordHeader {
    kind: RecordKind,
    hash: [u8; 32],
    len: usize,
}

fn parse_record_header(header: &[u8; RECORD_HEADER_LEN]) -> Result<RecordHeader, WireError> {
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
    let len = usize::try_from(len).map_err(|_| String::from("object payload length overflow"))?;
    Ok(RecordHeader { kind, hash, len })
}

struct PendingRecord {
    kind: RecordKind,
    hash: [u8; 32],
    len: usize,
    payload: Vec<u8>,
}

/// Incremental verifier for one fetch object stream.
///
/// Network chunks are fed in arbitrary boundaries; each complete record is
/// verified before its payload is moved into the returned object, so a
/// single record is buffered at a time and the full response is never
/// copied or retained.
pub(crate) struct ObjectStreamDecoder {
    header: [u8; RECORD_HEADER_LEN],
    header_len: usize,
    record: Option<PendingRecord>,
    objects: Vec<RemoteObject>,
    received: usize,
}

impl ObjectStreamDecoder {
    /// Start decoding a response stream.
    pub(crate) const fn new() -> Self {
        Self {
            header: [0; RECORD_HEADER_LEN],
            header_len: 0,
            record: None,
            objects: Vec::new(),
            received: 0,
        }
    }

    /// Accept the next chunk of response bytes.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<(), WireError> {
        let total = self
            .received
            .checked_add(chunk.len())
            .ok_or_else(|| String::from("response body length overflow"))?;
        if total > MAX_RESPONSE_LEN {
            return Err(format!(
                "response body of {total} bytes exceeds cap {MAX_RESPONSE_LEN}"
            ));
        }
        self.received = total;
        let mut input = chunk;
        while !input.is_empty() {
            if let Some(record) = self.record.as_mut() {
                let remaining = record.len - record.payload.len();
                let take = remaining.min(input.len());
                record.payload.extend_from_slice(&input[..take]);
                input = &input[take..];
                if record.payload.len() == record.len
                    && let Some(record) = self.record.take()
                {
                    let object = decode_record(record.kind, record.hash, record.payload)?;
                    self.objects.push(object);
                }
                continue;
            }
            let remaining = RECORD_HEADER_LEN - self.header_len;
            let take = remaining.min(input.len());
            let end = self.header_len + take;
            self.header[self.header_len..end].copy_from_slice(&input[..take]);
            self.header_len = end;
            input = &input[take..];
            if self.header_len == RECORD_HEADER_LEN {
                let header = self.header;
                self.header_len = 0;
                let RecordHeader { kind, hash, len } = parse_record_header(&header)?;
                if len == 0 {
                    let object = decode_record(kind, hash, Vec::new())?;
                    self.objects.push(object);
                } else {
                    self.record = Some(PendingRecord {
                        kind,
                        hash,
                        len,
                        payload: Vec::new(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Finish decoding and return every verified object in stream order.
    pub(crate) fn finish(self) -> Result<Vec<RemoteObject>, WireError> {
        if let Some(record) = self.record {
            return Err(format!(
                "truncated object payload: need {} bytes, only {} remain",
                record.len,
                record.payload.len()
            ));
        }
        if self.header_len != 0 {
            return Err(format!(
                "truncated object stream header: {} bytes remain, expected {RECORD_HEADER_LEN}",
                self.header_len
            ));
        }
        Ok(self.objects)
    }
}

/// One length-prefixed record borrowed from an object stream.
#[cfg(test)]
pub(crate) struct Record<'a> {
    /// Record kind.
    pub(crate) kind: RecordKind,
    /// Content hash (raw 32 bytes).
    pub(crate) hash: [u8; 32],
    /// Record payload.
    pub(crate) payload: &'a [u8],
}

/// Cursor over an object-stream body.
#[cfg(test)]
pub(crate) struct ObjectReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

#[cfg(test)]
impl<'a> ObjectReader<'a> {
    /// Start reading `bytes`.
    pub(crate) const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    /// Read the next complete record, or `None` at the end.
    pub(crate) fn next_record(&mut self) -> Result<Option<Record<'a>>, WireError> {
        if self.offset == self.bytes.len() {
            return Ok(None);
        }
        let remaining = self.bytes.len() - self.offset;
        if remaining < RECORD_HEADER_LEN {
            return Err(format!(
                "truncated object stream header: {remaining} bytes remain, expected {RECORD_HEADER_LEN}"
            ));
        }
        let mut header = [0u8; RECORD_HEADER_LEN];
        header.copy_from_slice(&self.bytes[self.offset..self.offset + RECORD_HEADER_LEN]);
        let RecordHeader { kind, hash, len } = parse_record_header(&header)?;
        let start = self.offset + RECORD_HEADER_LEN;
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

/// Encode a push body: one commands record followed by the object records.
///
/// The commands record carries the JSON request payload under the push-only
/// kind byte with an all-zero hash field (it names no content-addressed
/// object). Object records carry their canonical hash preimage payloads.
pub(crate) fn encode_push_body(
    commands_json: &[u8],
    objects: &[RemoteObject],
) -> Result<Vec<u8>, WireError> {
    let mut out = Vec::new();
    write_push_record(
        &mut out,
        RecordKind::Commands as u8,
        [0u8; 32],
        commands_json,
    )?;
    for object in objects {
        match object {
            RemoteObject::Blob { hash, payload } => {
                write_push_record(&mut out, RecordKind::Blob as u8, *hash.as_bytes(), payload)?;
            }
            RemoteObject::Root { hash, payload } => {
                write_push_record(&mut out, RecordKind::Root as u8, *hash.as_bytes(), payload)?;
            }
            RemoteObject::Dim { hash, payload } => {
                write_push_record(&mut out, RecordKind::Dim as u8, *hash.as_bytes(), payload)?;
            }
            RemoteObject::Region { hash, payload } => {
                write_push_record(
                    &mut out,
                    RecordKind::Region as u8,
                    *hash.as_bytes(),
                    payload,
                )?;
            }
            RemoteObject::Commit(commit) => {
                let payload = encode_commit_payload(commit)?;
                write_push_record(&mut out, RecordKind::Commit as u8, commit.id.0, &payload)?;
            }
        }
    }
    Ok(out)
}

fn write_push_record(
    out: &mut Vec<u8>,
    kind: u8,
    hash: [u8; 32],
    payload: &[u8],
) -> Result<(), WireError> {
    let len = u64::try_from(payload.len())
        .map_err(|_| String::from("object payload length overflows u64"))?;
    if len > MAX_OBJECT_LEN {
        return Err(format!(
            "object payload of {len} bytes exceeds cap {MAX_OBJECT_LEN}"
        ));
    }
    let total = out
        .len()
        .checked_add(RECORD_HEADER_LEN)
        .and_then(|size| size.checked_add(payload.len()))
        .ok_or_else(|| String::from("push body length overflow"))?;
    if total > MAX_RESPONSE_LEN {
        return Err(format!("push body exceeds the {MAX_RESPONSE_LEN} byte cap"));
    }
    out.reserve(RECORD_HEADER_LEN + payload.len());
    out.push(kind);
    out.extend_from_slice(&hash);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

fn encode_commit_payload(commit: &Commit) -> Result<Vec<u8>, WireError> {
    let mut parents = commit.parents.clone();
    parents.sort();
    parents.dedup();
    let derived = commit_hash(&parents, commit.created_at_ms, commit.root);
    if derived != commit.id {
        return Err(format!(
            "commit {} does not match its content hash {derived}",
            commit.id
        ));
    }
    let count =
        u64::try_from(parents.len()).map_err(|_| String::from("commit parent count overflow"))?;
    let mut payload = Vec::with_capacity(8 + parents.len() * 32 + 8 + 32);
    payload.extend_from_slice(&count.to_be_bytes());
    for parent in &parents {
        payload.extend_from_slice(&parent.0);
    }
    payload.extend_from_slice(&commit.created_at_ms.to_be_bytes());
    payload.extend_from_slice(commit.root.as_bytes());
    Ok(payload)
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
    let Advertisement {
        protocol,
        hash,
        active,
        refs: raw_refs,
    } = advertisement;
    if let Some(protocol) = protocol
        && protocol != 1
    {
        return Err(format!(
            "unsupported remote protocol {protocol}; this client speaks protocol 1"
        ));
    }
    if let Some(hash) = hash.as_deref()
        && hash != "blake3-256"
    {
        return Err(format!("unsupported remote hash algorithm {hash:?}"));
    }
    let advertised_active = active
        .as_deref()
        .map(|raw| {
            normalize_ref_name(raw, None)
                .map_err(|message| format!("invalid active ref name {raw:?}: {message}"))
        })
        .transpose()?;
    let mut refs = Vec::with_capacity(raw_refs.len());
    for raw in raw_refs {
        let name = normalize_ref_name(&raw.name, raw.kind.as_deref())
            .map_err(|message| format!("invalid advertised ref name {:?}: {message}", raw.name))?;
        let commit = CommitId::from_str(&raw.commit).map_err(|err| {
            format!(
                "invalid commit id {:?} for advertised ref {name}: {err}",
                raw.commit
            )
        })?;
        refs.push(RemoteRef {
            active: raw.active || advertised_active.as_ref() == Some(&name),
            name,
            commit,
        });
    }
    Ok(refs)
}

fn normalize_ref_name(raw: &str, kind: Option<&str>) -> Result<Ref, WireError> {
    match Ref::from_full(raw) {
        Ok(full) => return Ok(full),
        Err(err) if raw.starts_with("refs/") => {
            return Err(format!("invalid full ref name {raw:?}: {err}"));
        }
        Err(_) => {}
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
    if parents.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(String::from(
            "commit parents must be strictly ascending (sorted and unique)",
        ));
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
/// accepted when either legal rule's normalization produces the key: the
/// validated raw NBT digest shared by the entities and poi families, or the
/// region-family normalized digest. The payload is decompressed once, and a
/// raw digest that already matches skips the level-chunk parse. The server
/// applies the same rule with the kind it stored under.
pub(crate) fn verify_blob(hash: ChunkHash, payload: &[u8]) -> Result<(), WireError> {
    let mut raw_nbt = Vec::new();
    decompress_into(payload, &mut raw_nbt)
        .map_err(|err| format!("blob {hash} is not a decodable chunk payload: {err}"))?;

    let raw_hash = ChunkHash::new(hash_bytes(&raw_nbt));
    if raw_hash == hash
        && Chunk::new(RegionKind::Entities, 0, 0, payload)
            .normalized_hash_from_nbt(&raw_nbt)
            .is_ok_and(|actual| actual == hash)
    {
        return Ok(());
    }

    match Chunk::new(RegionKind::Region, 0, 0, payload).normalized_hash_from_nbt(&raw_nbt) {
        Ok(actual) if actual == hash => Ok(()),
        Ok(actual) => Err(format!("blob {hash} normalized to {actual}, not its key")),
        Err(_) => Err(format!("blob {hash} is not a decodable chunk payload")),
    }
}

fn decode_record(
    kind: RecordKind,
    hash: [u8; 32],
    payload: Vec<u8>,
) -> Result<RemoteObject, WireError> {
    match kind {
        RecordKind::Commands => Err(String::from(
            "fetch response carried a push-only commands record",
        )),
        RecordKind::Blob => {
            let hash = ChunkHash::new(hash);
            verify_blob(hash, &payload)?;
            Ok(RemoteObject::Blob { hash, payload })
        }
        RecordKind::Root => {
            let hash = decode_root(hash, &payload)?;
            Ok(RemoteObject::Root { hash, payload })
        }
        RecordKind::Dim => {
            let hash = decode_dim(hash, &payload)?;
            Ok(RemoteObject::Dim { hash, payload })
        }
        RecordKind::Region => {
            let hash = decode_region(hash, &payload)?;
            Ok(RemoteObject::Region { hash, payload })
        }
        RecordKind::Commit => {
            let commit = decode_commit(hash, &payload)?;
            Ok(RemoteObject::Commit(commit))
        }
    }
}

/// Decode and verify one complete fetch object stream.
#[cfg(test)]
pub(crate) fn decode_stream(body: &[u8]) -> Result<Vec<RemoteObject>, WireError> {
    let mut decoder = ObjectStreamDecoder::new();
    decoder.push(body)?;
    decoder.finish()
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

    #[test]
    fn verifies_an_entities_blob_by_its_validated_raw_nbt() {
        let nbt = [10u8, 0, 0, 0]; // Empty root compound.
        let mut payload = vec![3u8];
        payload.extend_from_slice(&nbt);
        let hash = ChunkHash::new(hash_bytes(&nbt));
        assert!(verify_blob(hash, &payload).is_ok());
        assert!(verify_blob(ChunkHash::new([7; 32]), &payload).is_err());

        let invalid = b"not nbt";
        let mut payload = vec![3u8];
        payload.extend_from_slice(invalid);
        let hash = ChunkHash::new(hash_bytes(invalid));
        assert!(verify_blob(hash, &payload).is_err());
    }

    #[test]
    fn rejects_non_canonical_commit_parents() {
        let root = RootHash::new([3u8; 32]);
        let first = CommitId([1u8; 32]);
        let second = CommitId([2u8; 32]);
        let payload = |parents: &[CommitId]| {
            let mut payload = Vec::new();
            payload.extend_from_slice(&(parents.len() as u64).to_be_bytes());
            for parent in parents {
                payload.extend_from_slice(&parent.0);
            }
            payload.extend_from_slice(&42u64.to_be_bytes());
            payload.extend_from_slice(root.as_bytes());
            payload
        };
        let canonical = commit_hash(&[first, second], 42, root);
        let valid = payload(&[first, second]);
        assert!(decode_commit(canonical.0, &valid).is_ok());

        let err = decode_commit(canonical.0, &payload(&[second, first])).unwrap_err();
        assert!(err.contains("ascending"), "{err}");

        let duplicated = commit_hash(&[first], 42, root);
        let err = decode_commit(duplicated.0, &payload(&[first, first])).unwrap_err();
        assert!(err.contains("ascending"), "{err}");
    }

    #[test]
    fn honors_the_envelope_active_ref() {
        let advertisement = Advertisement {
            protocol: Some(1),
            hash: Some("blake3-256".to_owned()),
            active: Some("main".to_owned()),
            refs: vec![
                RawRef {
                    name: "main".to_owned(),
                    commit: CommitId([1u8; 32]).to_string(),
                    active: false,
                    kind: None,
                },
                RawRef {
                    name: "other".to_owned(),
                    commit: CommitId([2u8; 32]).to_string(),
                    active: false,
                    kind: None,
                },
                RawRef {
                    name: "dev".to_owned(),
                    commit: CommitId([3u8; 32]).to_string(),
                    active: true,
                    kind: None,
                },
            ],
        };
        let refs = parse_advertisement(advertisement).unwrap();
        assert_eq!(
            refs.iter().map(|r| r.active).collect::<Vec<_>>(),
            [true, false, true]
        );
        assert_eq!(refs[0].name, Ref::branch(RefName::parse("main").unwrap()));
    }

    #[test]
    fn rejects_malformed_full_ref_names() {
        for name in [
            "refs/heads/HEAD",
            "refs/tags/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            let advertisement = Advertisement {
                protocol: Some(1),
                hash: None,
                active: None,
                refs: vec![RawRef {
                    name: name.to_owned(),
                    commit: CommitId([1u8; 32]).to_string(),
                    active: false,
                    kind: None,
                }],
            };
            let err = parse_advertisement(advertisement).unwrap_err();
            assert!(err.contains("invalid"), "{name}: {err}");
        }
    }

    #[test]
    fn streams_records_across_chunk_boundaries() {
        let root = RootHash::new([3u8; 32]);
        let id = commit_hash(&[], 42, root);
        let mut payload = Vec::new();
        payload.extend_from_slice(&0u64.to_be_bytes());
        payload.extend_from_slice(&42u64.to_be_bytes());
        payload.extend_from_slice(root.as_bytes());
        let mut body = vec![5u8];
        body.extend_from_slice(&id.0);
        body.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        body.extend_from_slice(&payload);

        let mut decoder = ObjectStreamDecoder::new();
        for chunk in body.chunks(7) {
            decoder.push(chunk).unwrap();
        }
        let objects = decoder.finish().unwrap();
        assert_eq!(objects.len(), 1);
        match &objects[0] {
            RemoteObject::Commit(commit) => assert_eq!(commit.id, id),
            other => panic!("unexpected object: {other:?}"),
        }

        let err = decode_stream(&body[..body.len() - 1]).unwrap_err();
        assert!(err.contains("truncated object payload"), "{err}");
    }
}

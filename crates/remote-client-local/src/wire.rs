//! Wire types for the remote sync protocol (ADR-0041): the ref
//! advertisement and the typed binary object stream.

use std::str::FromStr as _;

use postcard::{DecodeError, DeserializerError, UnexpectedEnd};
use sekai_anvil::verify_chunk_hash;
use sekai_remote_client::protocol::{
    CommitRecord, HASH_ALGORITHM, MAX_OBJECT_LEN, MAX_RESPONSE_LEN, ObjectRecord, PROTOCOL_VERSION,
};
use sekai_remote_client::{RemoteObject, RemoteRef};
use sekai_storage::{DimNode, RegionNode, RootNode, commit_hash};
use sekai_util::{Commit, CommitId, DimHash, Ref, RefName, RegionHash, RootHash};
use serde::Deserialize;

/// Internal wire decoding failure; the caller attaches the operation.
pub(crate) type WireError = String;

/// Streaming decoder for one fetch object stream.
///
/// Bytes are consumed as chunks arrive: each complete postcard record is
/// verified immediately and only the unconsumed tail of a partial record is
/// retained, so the decoder does not keep the whole response body in memory
/// alongside the decoded objects.
pub(crate) struct ObjectStreamDecoder {
    pending: Vec<u8>,
    objects: Vec<RemoteObject>,
    received: usize,
    parse_at: usize,
}

/// Decode and verify every complete record at the front of `remaining`,
/// returning how many bytes were consumed. An incomplete trailing record is
/// left for the next chunk.
fn decode_available(
    objects: &mut Vec<RemoteObject>,
    mut remaining: &[u8],
) -> Result<usize, WireError> {
    let total = remaining.len();
    loop {
        if remaining.is_empty() {
            return Ok(total);
        }
        let parsed: Result<
            (ObjectRecord, &[u8]),
            DeserializerError<UnexpectedEnd, core::convert::Infallible>,
        > = postcard::take_from_bytes(remaining);
        match parsed {
            Ok((record, rest)) => {
                objects.push(decode_record(record)?);
                remaining = rest;
            }
            Err(DeserializerError::Decode(DecodeError::Pop(UnexpectedEnd))) => {
                return Ok(total - remaining.len());
            }
            Err(other) => return Err(format!("invalid object stream record: {other}")),
        }
    }
}

impl ObjectStreamDecoder {
    /// Start decoding a response stream.
    pub(crate) const fn new() -> Self {
        Self {
            pending: Vec::new(),
            objects: Vec::new(),
            received: 0,
            parse_at: 0,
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

        let mut remaining = chunk;
        while !remaining.is_empty() {
            if self.pending.is_empty() {
                let consumed = decode_available(&mut self.objects, remaining)?;
                if consumed == remaining.len() {
                    break;
                }
                self.pending.extend_from_slice(&remaining[consumed..]);
                // Growing the retry threshold avoids rescanning a large
                // partial record on every small network chunk.
                self.parse_at = self
                    .pending
                    .len()
                    .saturating_mul(2)
                    .max(self.pending.len().saturating_add(1));
                break;
            }

            let target = self.parse_at.max(self.pending.len().saturating_add(1));
            let take = target
                .saturating_sub(self.pending.len())
                .min(remaining.len());
            self.pending.extend_from_slice(&remaining[..take]);
            remaining = &remaining[take..];
            if self.pending.len() < self.parse_at {
                break;
            }

            let consumed = decode_available(&mut self.objects, &self.pending)?;
            if consumed == 0 {
                self.parse_at = self
                    .pending
                    .len()
                    .saturating_mul(2)
                    .max(self.pending.len().saturating_add(1));
                continue;
            }
            if consumed == self.pending.len() {
                self.pending = Vec::new();
                self.parse_at = 0;
            } else {
                self.pending = self.pending.split_off(consumed);
                self.parse_at = self
                    .pending
                    .len()
                    .saturating_mul(2)
                    .max(self.pending.len().saturating_add(1));
            }
        }
        Ok(())
    }

    /// Finish decoding and return every verified object in stream order.
    pub(crate) fn finish(mut self) -> Result<Vec<RemoteObject>, WireError> {
        if self.pending.is_empty() {
            return Ok(self.objects);
        }
        let consumed = decode_available(&mut self.objects, &self.pending)?;
        if consumed != self.pending.len() {
            return Err(String::from("truncated object stream record"));
        }
        Ok(self.objects)
    }
}

/// Encode a push body: one commands record followed by the object records.
///
/// Records are serialized sequentially with postcard. The commands record
/// carries the JSON request payload; object records carry typed hashes and
/// their canonical hash preimage payloads.
pub(crate) fn encode_push_body(
    commands_json: &str,
    objects: impl IntoIterator<Item = RemoteObject>,
) -> Result<Vec<u8>, WireError> {
    let mut out = Vec::new();
    write_push_record(&mut out, &ObjectRecord::Commands(commands_json.to_owned()))?;
    for object in objects {
        let record = match object {
            RemoteObject::Blob { hash, payload } => ObjectRecord::Blob { hash, payload },
            RemoteObject::Root { hash, payload } => ObjectRecord::Root { hash, payload },
            RemoteObject::Dim { hash, payload } => ObjectRecord::Dim { hash, payload },
            RemoteObject::Region { hash, payload } => ObjectRecord::Region { hash, payload },
            RemoteObject::Commit(commit) => {
                let mut parents = commit.parents;
                parents.sort();
                parents.dedup();
                let derived = commit_hash(&parents, commit.created_at_ms, commit.root);
                if derived != commit.id {
                    return Err(format!(
                        "commit {} does not match its content hash {derived}",
                        commit.id
                    ));
                }
                ObjectRecord::Commit(CommitRecord {
                    id: commit.id,
                    created_at_ms: commit.created_at_ms,
                    parents,
                    root: commit.root,
                })
            }
        };
        write_push_record(&mut out, &record)?;
    }
    Ok(out)
}

fn record_encoded_len(record: &ObjectRecord) -> Result<usize, WireError> {
    if let Some(payload_len) = record.payload_len() {
        let payload_u64 = u64::try_from(payload_len)
            .map_err(|_| String::from("object payload length overflows u64"))?;
        if payload_u64 > MAX_OBJECT_LEN {
            return Err(format!(
                "object payload of {payload_u64} bytes exceeds cap {MAX_OBJECT_LEN}"
            ));
        }
        // Content record layout: variant tag, 32-byte hash, payload length
        // varint, and payload bytes. Computing it from the length avoids
        // walking a multi-megabyte payload once to size and again to encode.
        return 1usize
            .checked_add(32)
            .and_then(|len| len.checked_add(postcard::varint::bytes_to_encode(payload_u64)))
            .and_then(|len| len.checked_add(payload_len))
            .ok_or_else(|| String::from("object record length overflow"));
    }
    postcard::serialized_size(record).map_err(|err| format!("encoding push record failed: {err}"))
}

fn write_push_record(out: &mut Vec<u8>, record: &ObjectRecord) -> Result<(), WireError> {
    let record_len = record_encoded_len(record)?;
    let total = out
        .len()
        .checked_add(record_len)
        .ok_or_else(|| String::from("push body length overflow"))?;
    if total > MAX_RESPONSE_LEN {
        return Err(format!("push body exceeds the {MAX_RESPONSE_LEN} byte cap"));
    }
    if total > out.capacity() {
        let capacity = out
            .capacity()
            .saturating_mul(2)
            .max(total)
            .min(MAX_RESPONSE_LEN);
        out.reserve_exact(capacity - out.len());
    }
    postcard::to_extend(record, out)
        .map_err(|err| format!("encoding push record failed: {err}"))?;
    Ok(())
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
        && protocol != PROTOCOL_VERSION
    {
        return Err(format!(
            "unsupported remote protocol {protocol}; this client speaks protocol {PROTOCOL_VERSION}"
        ));
    }
    if let Some(hash) = hash.as_deref()
        && hash != HASH_ALGORITHM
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

fn check_payload_len<T: std::fmt::Display>(hash: T, len: usize) -> Result<(), WireError> {
    let len = u64::try_from(len).map_err(|_| String::from("object payload length overflow"))?;
    if len > MAX_OBJECT_LEN {
        return Err(format!(
            "object {hash} payload of {len} bytes exceeds cap {MAX_OBJECT_LEN}"
        ));
    }
    Ok(())
}

/// Verify a commit record's typed fields and recompute its content-addressed
/// identifier.
fn decode_commit(record: CommitRecord) -> Result<Commit, WireError> {
    if record.parents.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(String::from(
            "commit parents must be strictly ascending (sorted and unique)",
        ));
    }
    let parent_bytes = u64::try_from(record.parents.len())
        .ok()
        .and_then(|count| count.checked_mul(32));
    if parent_bytes.is_none_or(|bytes| bytes > MAX_OBJECT_LEN) {
        return Err(String::from("commit record payload exceeds the size cap"));
    }
    let derived = commit_hash(&record.parents, record.created_at_ms, record.root);
    if derived != record.id {
        return Err(format!(
            "commit {} does not match its content hash {derived}",
            record.id
        ));
    }
    Ok(Commit::new(
        record.id,
        record.created_at_ms,
        record.parents,
        record.root,
    ))
}

/// Verify a root node record.
fn verify_root(hash: RootHash, payload: &[u8]) -> Result<(), WireError> {
    RootNode::decode(payload, hash)
        .map_err(|err| format!("invalid root tree node {hash}: {err}"))?;
    Ok(())
}

/// Verify a dimension node record.
fn verify_dim(hash: DimHash, payload: &[u8]) -> Result<(), WireError> {
    DimNode::decode(payload, hash).map_err(|err| format!("invalid dim tree node {hash}: {err}"))?;
    Ok(())
}

/// Verify a region node record.
fn verify_region(hash: RegionHash, payload: &[u8]) -> Result<(), WireError> {
    RegionNode::decode(payload, hash)
        .map_err(|err| format!("invalid region tree node {hash}: {err}"))?;
    Ok(())
}

fn decode_record(record: ObjectRecord) -> Result<RemoteObject, WireError> {
    match record {
        ObjectRecord::Commands(_) => Err(String::from(
            "fetch response carried a push-only commands record",
        )),
        ObjectRecord::Blob { hash, payload } => {
            check_payload_len(hash, payload.len())?;
            verify_chunk_hash(hash, &payload).map_err(|err| format!("blob {hash} {err}"))?;
            Ok(RemoteObject::Blob { hash, payload })
        }
        ObjectRecord::Root { hash, payload } => {
            check_payload_len(hash, payload.len())?;
            verify_root(hash, &payload)?;
            Ok(RemoteObject::Root { hash, payload })
        }
        ObjectRecord::Dim { hash, payload } => {
            check_payload_len(hash, payload.len())?;
            verify_dim(hash, &payload)?;
            Ok(RemoteObject::Dim { hash, payload })
        }
        ObjectRecord::Region { hash, payload } => {
            check_payload_len(hash, payload.len())?;
            verify_region(hash, &payload)?;
            Ok(RemoteObject::Region { hash, payload })
        }
        ObjectRecord::Commit(record) => Ok(RemoteObject::Commit(decode_commit(record)?)),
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
    use sekai_util::{ChunkHash, hash_bytes};

    #[test]
    fn reads_postcard_records_and_rejects_truncation() {
        let record = ObjectRecord::Blob {
            hash: ChunkHash::new([7u8; 32]),
            payload: b"abc".to_vec(),
        };
        let mut body = Vec::new();
        postcard::to_extend(&record, &mut body).unwrap();
        let (decoded, rest) = postcard::take_from_bytes::<ObjectRecord>(&body).unwrap();
        assert_eq!(decoded, record);
        assert_eq!(rest, &[] as &[u8]);

        let short = &body[..body.len() - 1];
        assert!(matches!(
            postcard::take_from_bytes::<ObjectRecord>(short),
            Err(DeserializerError::Decode(DecodeError::Pop(UnexpectedEnd)))
        ));

        let bad_kind = [9u8; 41];
        assert!(postcard::take_from_bytes::<ObjectRecord>(&bad_kind).is_err());
    }

    #[test]
    fn decodes_a_typed_commit_record() {
        let root = RootHash::new([3u8; 32]);
        let parent = CommitId([1u8; 32]);
        let record = CommitRecord {
            id: commit_hash(&[parent], 42, root),
            created_at_ms: 42,
            parents: vec![parent],
            root,
        };
        let commit = decode_commit(record.clone()).unwrap();
        assert_eq!(commit.id, record.id);
        assert_eq!(commit.parents, [parent]);
        assert_eq!(commit.created_at_ms, 42);
        assert_eq!(commit.root, root);

        let wrong = CommitRecord {
            created_at_ms: 43,
            ..record
        };
        assert!(decode_commit(wrong).is_err());
    }

    #[test]
    fn blob_verification_uses_the_blob_hash_not_raw_bytes() {
        let payload = b"not a chunk";
        let raw = ChunkHash::new(hash_bytes(payload));
        assert!(verify_chunk_hash(raw, payload).is_err());
    }

    #[test]
    fn verifies_an_entities_blob_by_its_validated_raw_nbt() {
        let nbt = [10u8, 0, 0, 0]; // Empty root compound.
        let mut payload = vec![3u8];
        payload.extend_from_slice(&nbt);
        let hash = ChunkHash::new(hash_bytes(&nbt));
        assert!(verify_chunk_hash(hash, &payload).is_ok());
        assert!(verify_chunk_hash(ChunkHash::new([7; 32]), &payload).is_err());

        let invalid = b"not nbt";
        let mut payload = vec![3u8];
        payload.extend_from_slice(invalid);
        let hash = ChunkHash::new(hash_bytes(invalid));
        assert!(verify_chunk_hash(hash, &payload).is_err());
    }

    #[test]
    fn rejects_non_canonical_commit_parents() {
        let root = RootHash::new([3u8; 32]);
        let first = CommitId([1u8; 32]);
        let second = CommitId([2u8; 32]);
        let record = |parents: Vec<CommitId>| CommitRecord {
            id: commit_hash(&parents, 42, root),
            created_at_ms: 42,
            parents,
            root,
        };
        assert!(decode_commit(record(vec![first, second])).is_ok());

        let err = decode_commit(record(vec![second, first])).unwrap_err();
        assert!(err.contains("ascending"), "{err}");

        let err = decode_commit(record(vec![first, first])).unwrap_err();
        assert!(err.contains("ascending"), "{err}");
    }

    #[test]
    fn honors_the_envelope_active_ref() {
        let advertisement = Advertisement {
            protocol: Some(PROTOCOL_VERSION),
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
                protocol: Some(PROTOCOL_VERSION),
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
        let record = ObjectRecord::Commit(CommitRecord {
            id,
            created_at_ms: 42,
            parents: Vec::new(),
            root,
        });
        let mut body = Vec::new();
        postcard::to_extend(&record, &mut body).unwrap();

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
        assert!(err.contains("truncated object stream record"), "{err}");
    }

    #[test]
    fn rejects_commands_records_and_oversized_payloads() {
        let mut body = Vec::new();
        postcard::to_extend(&ObjectRecord::Commands(String::new()), &mut body).unwrap();
        let err = decode_stream(&body).unwrap_err();
        assert!(err.contains("push-only commands"), "{err}");

        let err = decode_stream(&[9u8; 41]).unwrap_err();
        assert!(err.contains("invalid object stream record"), "{err}");

        let oversized = usize::try_from(MAX_OBJECT_LEN).unwrap() + 1;
        let record = ObjectRecord::Blob {
            hash: ChunkHash::new([7u8; 32]),
            payload: vec![0u8; oversized],
        };
        let err = decode_record(record).unwrap_err();
        assert!(
            err.contains("size cap") || err.contains("exceeds cap"),
            "{err}"
        );
    }

    #[test]
    fn content_record_lengths_match_postcard_serialization() {
        for len in [0usize, 1, 127, 128, 16_383, 16_384, 65_535, 65_536] {
            let record = ObjectRecord::Blob {
                hash: ChunkHash::new([1u8; 32]),
                payload: vec![0u8; len],
            };
            assert_eq!(
                record_encoded_len(&record).unwrap(),
                postcard::serialized_size(&record).unwrap(),
                "payload length {len}"
            );
        }
    }

    #[test]
    fn decodes_records_as_chunks_arrive_without_retaining_consumed_bytes() {
        let root = RootHash::new([3u8; 32]);
        let first = CommitRecord {
            id: commit_hash(&[], 42, root),
            created_at_ms: 42,
            parents: Vec::new(),
            root,
        };
        let second = CommitRecord {
            id: commit_hash(&[first.id], 43, root),
            created_at_ms: 43,
            parents: vec![first.id],
            root,
        };
        let mut first_bytes = Vec::new();
        postcard::to_extend(&ObjectRecord::Commit(first), &mut first_bytes).unwrap();
        let mut second_bytes = Vec::new();
        postcard::to_extend(&ObjectRecord::Commit(second), &mut second_bytes).unwrap();

        let mut decoder = ObjectStreamDecoder::new();
        decoder.push(&first_bytes).unwrap();
        assert_eq!(decoder.objects.len(), 1);
        assert_eq!(decoder.pending.len(), 0);
        for chunk in second_bytes.chunks(5) {
            decoder.push(chunk).unwrap();
        }
        let objects = decoder.finish().unwrap();
        assert_eq!(objects.len(), 2);
    }
}

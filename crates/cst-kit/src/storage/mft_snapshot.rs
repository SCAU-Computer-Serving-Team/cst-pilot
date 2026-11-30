//! Single-pass streaming immutable `$MFT` snapshot builder (`FullFileSnapshot` & `DirSummarySnapshot`).
//!
//! Built on `ntfs-ng = "=0.1.2"` with bounded streaming window (`window(16)`) and `FastU64Hasher`.
//! Once built and wrapped in `Arc<VolumeSnapshot>`, snapshots are strictly read-only and lock-free.

use super::freshness::UsnAnchor;
use super::volume::{query_volume_alignment, raw_volume_device_path};
use super::{FastU64Map, MftFallbackReason, fast_u64_map_with_capacity};
use crate::diagnostics::scan::{
    Ranked, STALE_AGE_SECS, STALE_MIN_BYTES, SensitivePathFilter, TopN, ext_key,
    format_modified_utc, hardlink_rank_key,
};
use crate::diagnostics::volume_index::VolumeIdentity;
use crate::diagnostics::walk::is_cloud_reparse_tag;
use ntfs_ng::{
    BootSector, FileReference,
    mft::Mft,
    records,
    scan::{Chunk, Entry as ScanEntry, Projection, Scan},
    source::{Device, DeviceOptions, ReadAt, read_at},
    time::unix_seconds_u32,
    types,
    value::{FileName, StandardInformation},
};
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

/// Record threshold below which `FullFileSnapshot` (full file + dir index) is built.
pub const FULL_SNAPSHOT_MAX_RECORDS: u64 = 6_000_000;
/// Hard record ceiling above which `$MFT` falls back directly to Win32 `walk`.
pub const DIR_ONLY_MAX_RECORDS: u64 = 20_000_000;
/// Maximum tolerable corrupt-record ratio (`1%`) before rejecting a volume snapshot.
pub const MAX_CORRUPT_RATIO: f64 = 0.01;
const MAX_MFT_THREADS: usize = 8;
const SCAN_WINDOW: usize = 16;
const SCAN_CHUNK_BYTES: usize = 2 << 20;
const MAX_EXTENSION_KEYS: usize = 65_536;
const TOP_LIMIT: usize = 100;
const NTFS_CLOUD_RECALL_MASK: u32 = 0x0000_1000 | 0x0004_0000 | 0x0040_0000;

pub const FILE_FLAG_REPARSE: u16 = 1 << 0;
pub const FILE_FLAG_CLOUD_HYDRATED: u16 = 1 << 1;
pub const FILE_FLAG_CLOUD_RECALL: u16 = 1 << 2;
pub const FILE_FLAG_LOSSY_NAME: u16 = 1 << 3;
pub const FILE_FLAG_MISSING_DATA: u16 = 1 << 4;
pub const FILE_FLAG_HAS_EXTRA_LINKS: u16 = 1 << 5;
pub const FILE_FLAG_PRIMARY_DOS_ONLY: u16 = 1 << 6;

pub const DIR_FLAG_REACHABLE: u16 = 1 << 0;
pub const DIR_FLAG_REPARSE: u16 = 1 << 1;
pub const DIR_FLAG_PRUNED: u16 = 1 << 2;
pub const DIR_FLAG_IN_GIT: u16 = 1 << 3;
pub const DIR_FLAG_LOSSY_NAME: u16 = 1 << 4;
pub const DIR_FLAG_DOS_ONLY: u16 = 1 << 5;

pub const LINK_FLAG_LOSSY_NAME: u16 = 1 << 0;
pub const LINK_FLAG_DOS_ONLY: u16 = 1 << 1;
pub const LINK_FLAG_DROPPED_ALIAS: u16 = 1 << 2;

/// Compact 24-byte file node with inlined primary name edge.
/// Stores logical EOF size in `size_bytes`; cloud placeholder local bytes live in the side map.
#[derive(Clone, Copy, Debug)]
pub struct FlatFileNode {
    pub size_bytes: u64,
    pub parent_dir: u32,
    pub name_off: u32,
    pub mtime_secs: u32,
    pub name_len: u16,
    pub flags: u16,
}

const _: () = assert!(std::mem::size_of::<FlatFileNode>() == 24);

/// Compact 32-byte directory node with pre-aggregated `subtree_bytes`.
#[derive(Clone, Copy, Debug)]
pub struct FlatDirNode {
    pub file_ref: u64,
    pub subtree_bytes: u64,
    pub parent_dir: u32,
    pub name_off: u32,
    pub name_len: u16,
    pub depth: u16,
    pub flags: u16,
    pub _pad: u16,
}

const _: () = assert!(std::mem::size_of::<FlatDirNode>() == 32);

/// Compact 16-byte extra hardlink edge (allocated only for the ~3% multi-link files).
#[derive(Clone, Copy, Debug)]
pub struct FlatExtraLink {
    pub file_idx: u32,
    pub parent_dir: u32,
    pub name_off: u32,
    pub name_len: u16,
    pub flags: u16,
}

const _: () = assert!(std::mem::size_of::<FlatExtraLink>() == 16);

/// Per-entry fault-tolerance telemetry recorded without aborting the whole volume.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SnapshotQuality {
    pub total_records: u64,
    pub corrupt_records: u64,
    pub missing_data_count: u64,
    pub orphan_count: u64,
    pub attr_parse_errors: u64,
}

/// Immutable full-volume file + directory snapshot (`R <= 6M`).
pub struct FullFileSnapshot {
    pub root_dir_id: u32,
    pub files: Vec<FlatFileNode>,
    pub dirs: Vec<FlatDirNode>,
    pub extra_links: Vec<FlatExtraLink>,
    pub name_arena: Vec<u8>,
    pub ref_to_dir: FastU64Map<u32>,
    /// Side table for cloud placeholders storing `file_idx -> min(logical, allocated)`.
    pub cloud_local_bytes: FastU64Map<u64>,
    /// Side table for multi-hardlink files (`~3%`) mapping `file_ref -> file_idx` for exact `ls`
    /// direct-file vs subdirectory hardlink reconciliation.
    pub hardlink_file_refs: FastU64Map<u32>,
    /// Winning `parent_dir` for multi-hardlink files during whole-volume aggregation.
    pub hardlink_winner_dir: FastU64Map<u32>,
    pub dir_mtimes: Vec<u32>,
}

impl FullFileSnapshot {
    #[inline]
    pub fn slice_name(&self, off: u32, len: u16) -> &str {
        let start = off as usize;
        let end = start.saturating_add(len as usize);
        self.name_arena
            .get(start..end)
            .and_then(|b| std::str::from_utf8(b).ok())
            .unwrap_or("")
    }

    /// Storage diagnostic size for `ls` / `disk(usage)` matching `walk.rs::classify_win_entry`.
    #[inline]
    pub fn file_storage_bytes(&self, file_idx: usize) -> u64 {
        let f = &self.files[file_idx];
        if (f.flags & (FILE_FLAG_CLOUD_RECALL | FILE_FLAG_CLOUD_HYDRATED)) != 0 {
            self.cloud_local_bytes
                .get(&(file_idx as u64))
                .copied()
                .unwrap_or(f.size_bytes)
        } else if (f.flags & FILE_FLAG_REPARSE) != 0 {
            0
        } else {
            f.size_bytes
        }
    }

    /// Reconstructs volume-relative path using `sep` (`\` or `/`) for a reachable directory.
    /// Root directory returns `""`.
    pub fn dir_rel_path(&self, dir_id: usize, sep: char) -> Option<String> {
        let d = self.dirs.get(dir_id)?;
        if (d.flags & DIR_FLAG_REACHABLE) == 0 {
            return None;
        }
        if dir_id as u32 == self.root_dir_id {
            return Some(String::new());
        }
        let mut parts: Vec<&str> = Vec::with_capacity(usize::from(d.depth).min(32));
        let mut cur = dir_id;
        let mut hops = 0usize;
        while cur as u32 != self.root_dir_id {
            if hops > 512 {
                return None;
            }
            hops += 1;
            let node = self.dirs.get(cur)?;
            if (node.flags & DIR_FLAG_REACHABLE) == 0 {
                return None;
            }
            parts.push(self.slice_name(node.name_off, node.name_len));
            if node.parent_dir == u32::MAX {
                return None;
            }
            cur = node.parent_dir as usize;
        }
        parts.reverse();
        let cap: usize = parts.iter().map(|s| s.len() + 1).sum();
        let mut out = String::with_capacity(cap);
        for (i, part) in parts.into_iter().enumerate() {
            if i > 0 {
                out.push(sep);
            }
            out.push_str(part);
        }
        Some(out)
    }

    /// Returns `true` when `dir_id` equals `ancestor` or lies strictly inside `ancestor`'s subtree.
    pub fn is_descendant_or_self(&self, mut dir_id: u32, ancestor: u32) -> bool {
        if dir_id == ancestor {
            return true;
        }
        let Some(anc) = self.dirs.get(ancestor as usize) else {
            return false;
        };
        let anc_depth = anc.depth;
        let mut hops = 0usize;
        while let Some(d) = self.dirs.get(dir_id as usize) {
            if d.depth <= anc_depth || hops > 512 {
                return dir_id == ancestor;
            }
            hops += 1;
            if d.parent_dir == ancestor {
                return true;
            }
            if d.parent_dir == u32::MAX || d.parent_dir == dir_id {
                return false;
            }
            dir_id = d.parent_dir;
        }
        false
    }

    /// Resolves a directory by live 64-bit NTFS `file_id` (preferred) or case-insensitive relative path.
    pub fn locate_dir(&self, file_id: Option<u64>, rel_backslash: &str) -> Option<u32> {
        if rel_backslash.is_empty() {
            return Some(self.root_dir_id);
        }
        if let Some(id) = file_id.filter(|&v| v != 0)
            && let Some(&did) = self.ref_to_dir.get(&id)
            && let Some(actual) = self.dir_rel_path(did as usize, '\\')
            && actual.eq_ignore_ascii_case(rel_backslash)
        {
            return Some(did);
        }
        // Fallback linear lookup on directory names by matching leaf segment first.
        let leaf = rel_backslash.rsplit('\\').next().unwrap_or(rel_backslash);
        for (idx, d) in self.dirs.iter().enumerate() {
            if (d.flags & DIR_FLAG_REACHABLE) == 0 {
                continue;
            }
            if self
                .slice_name(d.name_off, d.name_len)
                .eq_ignore_ascii_case(leaf)
                && self
                    .dir_rel_path(idx, '\\')
                    .is_some_and(|p| p.eq_ignore_ascii_case(rel_backslash))
            {
                return Some(idx as u32);
            }
        }
        None
    }

    pub fn estimated_bytes(&self) -> usize {
        self.files.capacity() * std::mem::size_of::<FlatFileNode>()
            + self.dirs.capacity() * std::mem::size_of::<FlatDirNode>()
            + self.extra_links.capacity() * std::mem::size_of::<FlatExtraLink>()
            + self.name_arena.capacity()
            + self.ref_to_dir.capacity() * 16
            + self.cloud_local_bytes.capacity() * 16
            + self.hardlink_file_refs.capacity() * 16
            + self.hardlink_winner_dir.capacity() * 16
            + self.dir_mtimes.capacity() * 4
    }
}

/// Immutable directory-only summary snapshot (`6M < R <= 20M`).
pub struct DirSummarySnapshot {
    pub root_dir_id: u32,
    pub dirs: Vec<FlatDirNode>,
    pub name_arena: Vec<u8>,
    pub ref_to_dir: FastU64Map<u32>,
    pub file_count: usize,
    pub total_bytes: u64,
    pub top_dirs: Vec<Ranked>,
    pub top_files: Vec<Ranked>,
    pub stale: Vec<Ranked>,
    pub extensions: HashMap<String, (u64, u64)>,
    pub ext_overflow: bool,
}

impl DirSummarySnapshot {
    #[inline]
    pub fn slice_name(&self, off: u32, len: u16) -> &str {
        let start = off as usize;
        let end = start.saturating_add(len as usize);
        self.name_arena
            .get(start..end)
            .and_then(|b| std::str::from_utf8(b).ok())
            .unwrap_or("")
    }

    pub fn dir_rel_path(&self, dir_id: usize, sep: char) -> Option<String> {
        let d = self.dirs.get(dir_id)?;
        if (d.flags & DIR_FLAG_REACHABLE) == 0 {
            return None;
        }
        if dir_id as u32 == self.root_dir_id {
            return Some(String::new());
        }
        let mut parts: Vec<&str> = Vec::with_capacity(usize::from(d.depth).min(32));
        let mut cur = dir_id;
        let mut hops = 0usize;
        while cur as u32 != self.root_dir_id {
            if hops > 512 {
                return None;
            }
            hops += 1;
            let node = self.dirs.get(cur)?;
            if (node.flags & DIR_FLAG_REACHABLE) == 0 {
                return None;
            }
            parts.push(self.slice_name(node.name_off, node.name_len));
            if node.parent_dir == u32::MAX {
                return None;
            }
            cur = node.parent_dir as usize;
        }
        parts.reverse();
        let cap: usize = parts.iter().map(|s| s.len() + 1).sum();
        let mut out = String::with_capacity(cap);
        for (i, part) in parts.into_iter().enumerate() {
            if i > 0 {
                out.push(sep);
            }
            out.push_str(part);
        }
        Some(out)
    }

    pub fn locate_dir(&self, file_id: Option<u64>, rel_backslash: &str) -> Option<u32> {
        if rel_backslash.is_empty() {
            return Some(self.root_dir_id);
        }
        if let Some(id) = file_id.filter(|&v| v != 0)
            && let Some(&did) = self.ref_to_dir.get(&id)
            && let Some(actual) = self.dir_rel_path(did as usize, '\\')
            && actual.eq_ignore_ascii_case(rel_backslash)
        {
            return Some(did);
        }
        let leaf = rel_backslash.rsplit('\\').next().unwrap_or(rel_backslash);
        for (idx, d) in self.dirs.iter().enumerate() {
            if (d.flags & DIR_FLAG_REACHABLE) == 0 {
                continue;
            }
            if self
                .slice_name(d.name_off, d.name_len)
                .eq_ignore_ascii_case(leaf)
                && self
                    .dir_rel_path(idx, '\\')
                    .is_some_and(|p| p.eq_ignore_ascii_case(rel_backslash))
            {
                return Some(idx as u32);
            }
        }
        None
    }

    pub fn estimated_bytes(&self) -> usize {
        self.dirs.capacity() * std::mem::size_of::<FlatDirNode>()
            + self.name_arena.capacity()
            + self.ref_to_dir.capacity() * 16
            + self.extensions.len() * 64
            + 8192
    }
}

pub enum SnapshotPayload {
    Full(FullFileSnapshot),
    DirSummary(DirSummarySnapshot),
}

/// Top-level immutable volume snapshot shared via `Arc<VolumeSnapshot>` across `ls`, `disk`, and `fffind`.
pub struct VolumeSnapshot {
    pub drive_upper: String,
    pub identity: VolumeIdentity,
    pub built_at: Instant,
    pub used_bytes_at_build: Option<u64>,
    pub usn_anchor: Option<UsnAnchor>,
    pub quality: SnapshotQuality,
    pub estimated_bytes: usize,
    pub payload: SnapshotPayload,
}

impl VolumeSnapshot {
    pub fn as_full(&self) -> Option<&FullFileSnapshot> {
        match &self.payload {
            SnapshotPayload::Full(f) => Some(f),
            SnapshotPayload::DirSummary(_) => None,
        }
    }

    pub fn is_dir_only(&self) -> bool {
        matches!(self.payload, SnapshotPayload::DirSummary(_))
    }

    pub fn raw_device_path(&self) -> String {
        raw_volume_device_path(&self.drive_upper, self.identity.volume_guid.as_deref())
    }
}

// ============================================================================
// Single-pass ntfs-ng streaming projection
// ============================================================================

#[derive(Clone, Copy)]
struct RawLink {
    parent_ref: u64,
    name_off: u32,
    name_len: u16,
    dos_only: bool,
    lossy: bool,
}

struct RawRecord {
    file_ref: u64,
    size_bytes: u64,
    allocated_bytes: u64,
    mtime_secs: u32,
    reparse_tag: Option<u32>,
    is_dir: bool,
    has_data: bool,
    has_attr_list: bool,
    is_cloud_recall: bool,
    link_start: u32,
    link_count: u16,
}

struct RawExtension {
    base_ref: u64,
    data_sizes: Option<(u64, u64)>,
    reparse_tag: Option<u32>,
    link_start: u32,
    link_count: u16,
}

#[derive(Default)]
struct StreamChunk {
    records: Vec<RawRecord>,
    links: Vec<RawLink>,
    extensions: Vec<RawExtension>,
    ext_links: Vec<RawLink>,
    names: String,
    attr_errors: u64,
}

struct StreamScratch {
    links: Vec<RawLink>,
    names: String,
}

struct StreamProjection;

fn extract_data_sizes(attr: &ntfs_ng::Attribute<'_>) -> Option<(u64, u64)> {
    if attr.is_resident() {
        let size = attr.data_size().ok()?;
        Some((size, size))
    } else {
        let ext = attr.non_resident().ok()?;
        if !ext.is_first() {
            return None;
        }
        let alloc = ext.total_allocated.unwrap_or(ext.allocated_size);
        Some((ext.data_size, alloc))
    }
}

fn extract_reparse_tag(attr: &ntfs_ng::Attribute<'_>) -> Option<u32> {
    let val = attr.value().ok()?;
    val.first_chunk::<4>().map(|c| u32::from_le_bytes(*c))
}

fn push_ntfs_name(name: ntfs_ng::Name<'_>, out: &mut String) -> Option<(u32, u16, bool)> {
    let start = out.len();
    let lossy = if name.push_strict(out).is_ok() {
        false
    } else {
        out.truncate(start);
        name.push_lossy(out);
        true
    };
    let s32 = u32::try_from(start).ok()?;
    let l16 = u16::try_from(out.len() - start).ok()?;
    Some((s32, l16, lossy))
}

impl Projection for StreamProjection {
    type Output = StreamChunk;
    type Scratch = StreamScratch;

    fn scratch(&self) -> Self::Scratch {
        StreamScratch {
            links: Vec::with_capacity(4),
            names: String::with_capacity(256),
        }
    }

    fn begin(&self, _scratch: &mut Self::Scratch, _chunk: Chunk) -> StreamChunk {
        StreamChunk::default()
    }

    fn entry(
        &self,
        out: &mut StreamChunk,
        scratch: &mut Self::Scratch,
        number: u64,
        entry: ScanEntry<'_>,
    ) {
        let ScanEntry::Record(record) = entry else {
            return;
        };
        let header = record.header();
        if !header.in_use() {
            return;
        }
        if !header.is_base() {
            let link_start = out.ext_links.len() as u32;
            let mut data_sizes = None;
            let mut reparse_tag = None;
            for attr in record.attributes() {
                let Ok(attr) = attr else {
                    out.attr_errors += 1;
                    break;
                };
                match attr.type_code() {
                    types::DATA if attr.is_unnamed() => {
                        if let Some(sizes) = extract_data_sizes(&attr) {
                            data_sizes = Some(sizes);
                        }
                    }
                    types::REPARSE_POINT => {
                        reparse_tag = Some(extract_reparse_tag(&attr).unwrap_or(0));
                    }
                    types::FILE_NAME => {
                        if let Ok(value) = attr.value()
                            && let Ok((parent, ns, name)) = FileName::link(value)
                            && let Some((off, len, lossy)) = push_ntfs_name(name, &mut out.names)
                        {
                            out.ext_links.push(RawLink {
                                parent_ref: parent.to_u64(),
                                name_off: off,
                                name_len: len,
                                dos_only: ns.is_dos_only(),
                                lossy,
                            });
                        }
                    }
                    _ => {}
                }
            }
            let link_count = u16::try_from(out.ext_links.len() - link_start as usize).unwrap_or(0);
            if data_sizes.is_some() || reparse_tag.is_some() || link_count > 0 {
                out.extensions.push(RawExtension {
                    base_ref: header.base_record.to_u64(),
                    data_sizes,
                    reparse_tag,
                    link_start,
                    link_count,
                });
            }
            return;
        }

        let is_root = number == records::ROOT;
        let is_user = number >= records::FIRST_USER;
        if !is_root && !is_user {
            return;
        }

        let file_ref = FileReference::new(number, header.sequence).to_u64();
        let is_dir = header.is_directory();
        let mut size_bytes = 0u64;
        let mut allocated_bytes = 0u64;
        let mut has_data = false;
        let mut has_attr_list = false;
        let mut is_cloud_recall = false;
        let mut mtime_secs = 0u32;
        let mut reparse_tag = None;
        scratch.links.clear();
        scratch.names.clear();

        for attr in record.attributes() {
            let Ok(attr) = attr else {
                out.attr_errors += 1;
                break;
            };
            match attr.type_code() {
                types::STANDARD_INFORMATION => {
                    if let Ok(value) = attr.value() {
                        if let Some(times) = StandardInformation::times_of(value) {
                            mtime_secs = unix_seconds_u32(times.modified);
                        }
                        if let Some(raw_attrs) = value
                            .get(32..36)
                            .and_then(|s| s.try_into().ok())
                            .map(u32::from_le_bytes)
                            && (raw_attrs & NTFS_CLOUD_RECALL_MASK) != 0
                        {
                            is_cloud_recall = true;
                        }
                    }
                }
                types::FILE_NAME => {
                    if let Ok(value) = attr.value()
                        && let Ok(fn_val) = FileName::parse(value)
                        && let Some((off, len, lossy)) =
                            push_ntfs_name(fn_val.name, &mut scratch.names)
                    {
                        scratch.links.push(RawLink {
                            parent_ref: fn_val.parent.to_u64(),
                            name_off: off,
                            name_len: len,
                            dos_only: fn_val.namespace.is_dos_only(),
                            lossy,
                        });
                    }
                }
                types::DATA if !is_dir && attr.is_unnamed() => {
                    if let Some((s, a)) = extract_data_sizes(&attr) {
                        size_bytes = s;
                        allocated_bytes = a;
                        has_data = true;
                    }
                }
                types::REPARSE_POINT => {
                    reparse_tag = Some(extract_reparse_tag(&attr).unwrap_or(0));
                }
                types::ATTRIBUTE_LIST => {
                    has_attr_list = true;
                }
                _ => {}
            }
        }

        // Filter DOS 8.3 aliases that already have a long-name sibling under the same parent.
        let link_start = out.links.len() as u32;
        for &lk in &scratch.links {
            if lk.dos_only
                && scratch
                    .links
                    .iter()
                    .any(|o| !o.dos_only && o.parent_ref == lk.parent_ref)
            {
                continue;
            }
            let src_start = lk.name_off as usize;
            let src_end = src_start + lk.name_len as usize;
            let s = scratch.names.get(src_start..src_end).unwrap_or("");
            let dst_off = out.names.len() as u32;
            out.names.push_str(s);
            out.links.push(RawLink {
                parent_ref: lk.parent_ref,
                name_off: dst_off,
                name_len: u16::try_from(s.len()).unwrap_or(u16::MAX),
                dos_only: lk.dos_only,
                lossy: lk.lossy,
            });
        }
        let link_count = u16::try_from(out.links.len() - link_start as usize).unwrap_or(0);
        if is_root || link_count > 0 || has_attr_list {
            out.records.push(RawRecord {
                file_ref,
                size_bytes,
                allocated_bytes,
                mtime_secs,
                reparse_tag,
                is_dir,
                has_data,
                has_attr_list,
                is_cloud_recall,
                link_start,
                link_count,
            });
        }
    }
}

// ============================================================================
// Public entry points (live Windows volume + offline synthetic MFT)
// ============================================================================

/// Builds an immutable `VolumeSnapshot` from a live elevated Windows NTFS volume.
pub fn build_from_windows_volume(
    drive_upper: &str,
    identity: VolumeIdentity,
    filter: &SensitivePathFilter,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<VolumeSnapshot, MftFallbackReason> {
    if cancel.is_cancelled() || Instant::now() >= deadline {
        return Err(MftFallbackReason::TimedOut);
    }
    let raw_path = raw_volume_device_path(drive_upper, identity.volume_guid.as_deref());
    // Capture volume used-bytes invariant and USN anchor BEFORE reading `$MFT` so any concurrent
    // write during scan will be observed on the very next freshness check.
    let used_bytes_at_build = super::volume::query_volume_used_bytes(drive_upper);
    let usn_anchor = super::freshness::query_usn_anchor(&raw_path);

    let alignment = query_volume_alignment(&raw_path);
    let device = Device::open(
        &raw_path,
        DeviceOptions {
            unbuffered: true,
            alignment,
            len: None,
        },
    )
    .map_err(|e| MftFallbackReason::VolumeOpenFailed(e.to_string()))?;

    if cancel.is_cancelled() || Instant::now() >= deadline {
        return Err(MftFallbackReason::TimedOut);
    }
    let mut boot_buf = [0u8; 512];
    read_at(&device, 0, &mut boot_buf)
        .map_err(|e| MftFallbackReason::VolumeOpenFailed(format!("引导扇区读取失败：{e}")))?;
    let boot = BootSector::parse(&boot_buf)
        .map_err(|e| MftFallbackReason::CorruptMft(format!("NTFS 引导扇区无效：{e:?}")))?;
    let mft = Mft::from_volume(&device, &boot)
        .map_err(|e| MftFallbackReason::CorruptMft(format!("$MFT 布局解析失败：{e:?}")))?;

    build_from_mft_with_cutoffs(
        drive_upper,
        identity,
        &mft,
        used_bytes_at_build,
        usn_anchor,
        filter,
        cancel,
        deadline,
        FULL_SNAPSHOT_MAX_RECORDS,
        DIR_ONLY_MAX_RECORDS,
    )
}

/// Builds an immutable `VolumeSnapshot` from any `ntfs-ng::Mft<S>` source (live or synthetic).
#[allow(clippy::too_many_arguments)]
pub fn build_from_mft<S: ReadAt + Sync>(
    drive_upper: &str,
    identity: VolumeIdentity,
    mft: &Mft<S>,
    used_bytes_at_build: Option<u64>,
    usn_anchor: Option<UsnAnchor>,
    filter: &SensitivePathFilter,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<VolumeSnapshot, MftFallbackReason> {
    build_from_mft_with_cutoffs(
        drive_upper,
        identity,
        mft,
        used_bytes_at_build,
        usn_anchor,
        filter,
        cancel,
        deadline,
        FULL_SNAPSHOT_MAX_RECORDS,
        DIR_ONLY_MAX_RECORDS,
    )
}

/// Configurable-cutoff variant for deterministic unit testing of the `Full -> DirSummary -> Fallback`
/// transitions without allocating 6M+ records.
#[allow(clippy::too_many_arguments)]
pub fn build_from_mft_with_cutoffs<S: ReadAt + Sync>(
    drive_upper: &str,
    identity: VolumeIdentity,
    mft: &Mft<S>,
    used_bytes_at_build: Option<u64>,
    usn_anchor: Option<UsnAnchor>,
    filter: &SensitivePathFilter,
    cancel: &CancellationToken,
    deadline: Instant,
    full_cutoff: u64,
    dir_only_cutoff: u64,
) -> Result<VolumeSnapshot, MftFallbackReason> {
    let total_records = mft.records();
    if total_records == 0 {
        return Err(MftFallbackReason::CorruptMft("$MFT 记录数为 0".into()));
    }
    if total_records > dir_only_cutoff {
        return Err(MftFallbackReason::RecordLimitExceeded(total_records));
    }

    if total_records <= full_cutoff {
        build_full_snapshot(
            drive_upper,
            identity,
            mft,
            total_records,
            used_bytes_at_build,
            usn_anchor,
            cancel,
            deadline,
        )
    } else {
        build_dir_summary_snapshot(
            drive_upper,
            identity,
            mft,
            total_records,
            used_bytes_at_build,
            usn_anchor,
            filter,
            cancel,
            deadline,
        )
    }
}

// ============================================================================
// Streaming FullFileSnapshot builder (R <= 6M)
// ============================================================================

struct RetainedExtension {
    base_ref: u64,
    data_sizes: Option<(u64, u64)>,
    reparse_tag: Option<u32>,
    links: Vec<(u64, String, bool, bool)>,
}

#[allow(clippy::too_many_arguments)]
fn build_full_snapshot<S: ReadAt + Sync>(
    drive_upper: &str,
    identity: VolumeIdentity,
    mft: &Mft<S>,
    total_records: u64,
    used_bytes_at_build: Option<u64>,
    usn_anchor: Option<UsnAnchor>,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<VolumeSnapshot, MftFallbackReason> {
    let est_files = ((total_records as usize) * 4 / 5).min(6_000_000);
    let est_dirs = ((total_records as usize) / 7).clamp(64, 1_500_000);

    let mut files: Vec<FlatFileNode> = Vec::with_capacity(est_files);
    let mut file_parent_refs: Vec<u64> = Vec::with_capacity(est_files);
    let mut dirs: Vec<FlatDirNode> = Vec::with_capacity(est_dirs);
    let mut dir_parent_refs: Vec<u64> = Vec::with_capacity(est_dirs);
    let mut dir_mtimes: Vec<u32> = Vec::with_capacity(est_dirs);
    let mut extra_links: Vec<FlatExtraLink> = Vec::with_capacity(est_files / 25);
    let mut extra_parent_refs: Vec<u64> = Vec::with_capacity(est_files / 25);
    let mut name_arena: Vec<u8> = Vec::with_capacity(est_files * 20);
    let mut ref_to_dir: FastU64Map<u32> = fast_u64_map_with_capacity(est_dirs);
    let mut cloud_local_bytes: FastU64Map<u64> = fast_u64_map_with_capacity(256);
    let mut hardlink_file_refs: FastU64Map<u32> = fast_u64_map_with_capacity(est_files / 30);

    // Sparse side tables for the <0.2% records carrying `$ATTRIBUTE_LIST`.
    let mut listed_files: FastU64Map<(u32, u64)> = fast_u64_map_with_capacity(128);
    let mut listed_dirs: FastU64Map<u32> = fast_u64_map_with_capacity(64);
    let mut retained_exts: Vec<RetainedExtension> = Vec::new();
    let mut quality = SnapshotQuality {
        total_records,
        ..Default::default()
    };

    let threads = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .min(MAX_MFT_THREADS);
    let cancel_flag = AtomicBool::new(false);
    let done_signal = (std::sync::Mutex::new(false), std::sync::Condvar::new());

    let summary = std::thread::scope(|scope| {
        let cf = &cancel_flag;
        let ds = &done_signal;
        let watcher = scope.spawn(move || {
            let (lock, cv) = ds;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*done {
                if cancel.is_cancelled() || Instant::now() >= deadline {
                    cf.store(true, Ordering::Release);
                    break;
                }
                let (guard, _) = cv
                    .wait_timeout(done, Duration::from_millis(20))
                    .unwrap_or_else(|e| e.into_inner());
                done = guard;
            }
        });

        let scan = Scan::new(mft)
            .threads(threads)
            .chunk_bytes(SCAN_CHUNK_BYTES)
            .window(SCAN_WINDOW)
            .cancel(&cancel_flag)
            .ordered(false);

        let res = scan.run(&StreamProjection, |_chunk, out| {
            if cancel.is_cancelled() || Instant::now() >= deadline {
                cf.store(true, Ordering::Release);
                return ControlFlow::Break(());
            }
            quality.attr_parse_errors = quality.attr_parse_errors.saturating_add(out.attr_errors);

            for rec in &out.records {
                let l_start = rec.link_start as usize;
                let l_end = l_start + rec.link_count as usize;
                let rlinks = &out.links[l_start..l_end];

                if rec.is_dir {
                    let chosen = rlinks
                        .iter()
                        .find(|l| !l.dos_only)
                        .or_else(|| rlinks.first());
                    let (parent_ref, name_off, name_len, mut dflags) = if let Some(lk) = chosen {
                        let s = out
                            .names
                            .get(lk.name_off as usize..lk.name_off as usize + lk.name_len as usize)
                            .unwrap_or("");
                        let off = name_arena.len() as u32;
                        name_arena.extend_from_slice(s.as_bytes());
                        let mut fl = 0u16;
                        if lk.lossy {
                            fl |= DIR_FLAG_LOSSY_NAME;
                        }
                        if lk.dos_only {
                            fl |= DIR_FLAG_DOS_ONLY;
                        }
                        (
                            lk.parent_ref,
                            off,
                            u16::try_from(s.len()).unwrap_or(u16::MAX),
                            fl,
                        )
                    } else {
                        (0u64, 0u32, 0u16, 0u16)
                    };
                    if rec.reparse_tag.is_some() || rec.is_cloud_recall {
                        dflags |= DIR_FLAG_REPARSE;
                    }
                    let did = dirs.len() as u32;
                    dirs.push(FlatDirNode {
                        file_ref: rec.file_ref,
                        subtree_bytes: 0,
                        parent_dir: u32::MAX,
                        name_off,
                        name_len,
                        depth: 0,
                        flags: dflags,
                        _pad: 0,
                    });
                    dir_parent_refs.push(parent_ref);
                    dir_mtimes.push(rec.mtime_secs);
                    ref_to_dir.insert(rec.file_ref, did);
                    if rec.has_attr_list {
                        listed_dirs.insert(rec.file_ref, did);
                    }
                } else {
                    let Some(first) = rlinks.first() else {
                        if rec.has_attr_list {
                            let file_idx = files.len() as u32;
                            let mut fflags = compute_file_flags(
                                rec.reparse_tag,
                                rec.is_cloud_recall,
                                rec.has_data,
                                false,
                                false,
                            );
                            if !rec.has_data {
                                fflags |= FILE_FLAG_MISSING_DATA;
                            }
                            files.push(FlatFileNode {
                                size_bytes: rec.size_bytes,
                                parent_dir: u32::MAX,
                                name_off: 0,
                                mtime_secs: rec.mtime_secs,
                                name_len: 0,
                                flags: fflags,
                            });
                            file_parent_refs.push(u64::MAX);
                            if (fflags & (FILE_FLAG_CLOUD_RECALL | FILE_FLAG_CLOUD_HYDRATED)) != 0
                                && rec.allocated_bytes < rec.size_bytes
                            {
                                cloud_local_bytes.insert(u64::from(file_idx), rec.allocated_bytes);
                            }
                            listed_files.insert(rec.file_ref, (file_idx, rec.allocated_bytes));
                        }
                        continue;
                    };

                    let s0 = out
                        .names
                        .get(
                            first.name_off as usize
                                ..first.name_off as usize + first.name_len as usize,
                        )
                        .unwrap_or("");
                    let off0 = name_arena.len() as u32;
                    name_arena.extend_from_slice(s0.as_bytes());

                    let mut fflags = compute_file_flags(
                        rec.reparse_tag,
                        rec.is_cloud_recall,
                        rec.has_data,
                        first.lossy,
                        first.dos_only,
                    );
                    if rlinks.len() > 1 {
                        fflags |= FILE_FLAG_HAS_EXTRA_LINKS;
                    }
                    let file_idx = files.len() as u32;
                    files.push(FlatFileNode {
                        size_bytes: rec.size_bytes,
                        parent_dir: u32::MAX,
                        name_off: off0,
                        mtime_secs: rec.mtime_secs,
                        name_len: u16::try_from(s0.len()).unwrap_or(u16::MAX),
                        flags: fflags,
                    });
                    file_parent_refs.push(first.parent_ref);
                    if (fflags & (FILE_FLAG_CLOUD_RECALL | FILE_FLAG_CLOUD_HYDRATED)) != 0
                        && rec.allocated_bytes < rec.size_bytes
                    {
                        cloud_local_bytes.insert(u64::from(file_idx), rec.allocated_bytes);
                    }
                    if rlinks.len() > 1 {
                        hardlink_file_refs.insert(rec.file_ref, file_idx);
                        for extra in &rlinks[1..] {
                            let sx = out
                                .names
                                .get(
                                    extra.name_off as usize
                                        ..extra.name_off as usize + extra.name_len as usize,
                                )
                                .unwrap_or("");
                            let offx = name_arena.len() as u32;
                            name_arena.extend_from_slice(sx.as_bytes());
                            let mut lflags = 0u16;
                            if extra.lossy {
                                lflags |= LINK_FLAG_LOSSY_NAME;
                            }
                            if extra.dos_only {
                                lflags |= LINK_FLAG_DOS_ONLY;
                            }
                            extra_links.push(FlatExtraLink {
                                file_idx,
                                parent_dir: u32::MAX,
                                name_off: offx,
                                name_len: u16::try_from(sx.len()).unwrap_or(u16::MAX),
                                flags: lflags,
                            });
                            extra_parent_refs.push(extra.parent_ref);
                        }
                    }
                    if rec.has_attr_list {
                        listed_files.insert(rec.file_ref, (file_idx, rec.allocated_bytes));
                    }
                }
            }

            // Retain only sparse non-base extension pieces (<0.2% of records).
            for ext in &out.extensions {
                let s = ext.link_start as usize;
                let e = s + ext.link_count as usize;
                let mut links = Vec::with_capacity(ext.link_count as usize);
                for lk in &out.ext_links[s..e] {
                    let name = out
                        .names
                        .get(lk.name_off as usize..lk.name_off as usize + lk.name_len as usize)
                        .unwrap_or("")
                        .to_owned();
                    links.push((lk.parent_ref, name, lk.dos_only, lk.lossy));
                }
                retained_exts.push(RetainedExtension {
                    base_ref: ext.base_ref,
                    data_sizes: ext.data_sizes,
                    reparse_tag: ext.reparse_tag,
                    links,
                });
            }

            ControlFlow::Continue(())
        });

        {
            let (lock, cv) = &done_signal;
            if let Ok(mut done) = lock.lock() {
                *done = true;
                cv.notify_all();
            }
        }
        let _ = watcher.join();
        res
    })
    .map_err(|e| {
        if cancel.is_cancelled() || Instant::now() >= deadline {
            MftFallbackReason::TimedOut
        } else {
            MftFallbackReason::CorruptMft(format!("$MFT 扫描中断：{e:?}"))
        }
    })?;

    if cancel.is_cancelled() || Instant::now() >= deadline || summary.stopped {
        return Err(MftFallbackReason::TimedOut);
    }

    quality.corrupt_records = summary
        .unreadable
        .saturating_add(summary.unmapped)
        .saturating_add(summary.damaged);
    if quality.corrupt_records > 0
        && (quality.corrupt_records as f64 / total_records as f64) > MAX_CORRUPT_RATIO
    {
        return Err(MftFallbackReason::CorruptMft(format!(
            "损坏记录 {} / {} 超过 1% 阈值",
            quality.corrupt_records, total_records
        )));
    }

    // Merge sparse extension records (`$ATTRIBUTE_LIST`).
    merge_full_extensions(
        &retained_exts,
        &listed_dirs,
        &mut listed_files,
        &mut dirs,
        &mut dir_parent_refs,
        &mut files,
        &mut file_parent_refs,
        &mut extra_links,
        &mut extra_parent_refs,
        &mut name_arena,
        &mut cloud_local_bytes,
        &mut hardlink_file_refs,
    );
    drop(retained_exts);
    drop(listed_dirs);
    drop(listed_files);

    // Count single-entry missing-$DATA faults without aborting the volume.
    for f in &files {
        if (f.flags & FILE_FLAG_MISSING_DATA) != 0 && (f.flags & FILE_FLAG_REPARSE) == 0 {
            quality.missing_data_count += 1;
        }
    }

    // Locate root directory (record 5).
    let root_dir_id = dirs
        .iter()
        .position(|d| (d.file_ref & 0x0000_FFFF_FFFF_FFFF) == records::ROOT)
        .ok_or_else(|| MftFallbackReason::CorruptMft("缺少根目录记录（record 5）".into()))?
        as u32;

    // Resolve `parent_ref -> parent_dir: u32` and release temporary `Vec<u64>` tables immediately.
    for (idx, &pref) in dir_parent_refs.iter().enumerate() {
        if idx as u32 == root_dir_id {
            dirs[idx].parent_dir = root_dir_id;
        } else if let Some(&pdir) = ref_to_dir.get(&pref) {
            dirs[idx].parent_dir = pdir;
        } else {
            quality.orphan_count += 1;
        }
    }
    drop(dir_parent_refs);

    for (idx, &pref) in file_parent_refs.iter().enumerate() {
        if let Some(&pdir) = ref_to_dir.get(&pref) {
            files[idx].parent_dir = pdir;
        } else {
            quality.orphan_count += 1;
        }
    }
    drop(file_parent_refs);

    for (idx, &pref) in extra_parent_refs.iter().enumerate() {
        if let Some(&pdir) = ref_to_dir.get(&pref) {
            extra_links[idx].parent_dir = pdir;
        }
    }
    drop(extra_parent_refs);

    // Deduplicate any extension-merged DOS aliases against long siblings under the same parent.
    dedup_post_merge_dos_aliases(&mut files, &mut extra_links);

    // Compute directory reachability, depth, reparse pruning, and `.git` markers top-down.
    let by_depth = compute_dir_topology(&mut dirs, &name_arena, root_dir_id);

    // Build reverse lookup for multi-hardlink extra edges so we can pick a single deterministic
    // owner directory per multi-link file during roll-up.
    let mut extra_by_file: FastU64Map<Vec<usize>> =
        fast_u64_map_with_capacity(hardlink_file_refs.len());
    for (eidx, lk) in extra_links.iter().enumerate() {
        if (lk.flags & LINK_FLAG_DROPPED_ALIAS) != 0 {
            continue;
        }
        extra_by_file
            .entry(u64::from(lk.file_idx))
            .or_default()
            .push(eidx);
    }

    let mut snap = FullFileSnapshot {
        root_dir_id,
        files,
        dirs,
        extra_links,
        name_arena,
        ref_to_dir,
        cloud_local_bytes,
        hardlink_file_refs,
        hardlink_winner_dir: fast_u64_map_with_capacity(extra_by_file.len()),
        dir_mtimes,
    };

    // Accumulate file bytes into direct parent directories (deterministic single-owner for hardlinks).
    let mut hardlink_winners: Vec<(u32, u32, u64)> = Vec::with_capacity(extra_by_file.len());
    for fi in 0..snap.files.len() {
        if fi & 0x3FFF == 0 && (cancel.is_cancelled() || Instant::now() >= deadline) {
            return Err(MftFallbackReason::TimedOut);
        }
        let bytes = snap.file_storage_bytes(fi);
        if bytes == 0 {
            continue;
        }
        let f = snap.files[fi];
        if (f.flags & FILE_FLAG_HAS_EXTRA_LINKS) == 0 {
            let pdir = f.parent_dir as usize;
            if let Some(d) = snap.dirs.get_mut(pdir)
                && (d.flags & DIR_FLAG_REACHABLE) != 0
                && (d.flags & DIR_FLAG_PRUNED) == 0
            {
                d.subtree_bytes = d.subtree_bytes.saturating_add(bytes);
            }
            continue;
        }

        // Multi-hardlink file: choose the lexicographically smallest reachable, non-pruned link.
        let mut best: Option<(u32, String, String)> = None;
        let mut consider = |pdir: u32, name_off: u32, name_len: u16| {
            let Some(d) = snap.dirs.get(pdir as usize) else {
                return;
            };
            if (d.flags & DIR_FLAG_REACHABLE) == 0 || (d.flags & DIR_FLAG_PRUNED) != 0 {
                return;
            }
            let Some(rel) = snap.dir_rel_path(pdir as usize, '\\') else {
                return;
            };
            let name = snap.slice_name(name_off, name_len);
            let replace = match &best {
                None => true,
                Some((_, best_rel, best_name)) => {
                    hardlink_rank_key(&rel, name) < hardlink_rank_key(best_rel, best_name)
                }
            };
            if replace {
                best = Some((pdir, rel, name.to_owned()));
            }
        };

        if f.parent_dir != u32::MAX && f.name_len > 0 {
            consider(f.parent_dir, f.name_off, f.name_len);
        }
        if let Some(list) = extra_by_file.get(&(fi as u64)) {
            for &eidx in list {
                let lk = snap.extra_links[eidx];
                if lk.parent_dir != u32::MAX {
                    consider(lk.parent_dir, lk.name_off, lk.name_len);
                }
            }
        }
        if let Some((win_dir, _, _)) = best {
            hardlink_winners.push((fi as u32, win_dir, bytes));
        }
    }
    for (fi, win_dir, bytes) in hardlink_winners {
        snap.dirs[win_dir as usize].subtree_bytes = snap.dirs[win_dir as usize]
            .subtree_bytes
            .saturating_add(bytes);
        snap.hardlink_winner_dir.insert(u64::from(fi), win_dir);
    }

    // Bottom-up directory subtree roll-up (descending depth).
    for &did in by_depth.iter().rev() {
        let d = snap.dirs[did as usize];
        if did == root_dir_id
            || (d.flags & DIR_FLAG_REACHABLE) == 0
            || (d.flags & DIR_FLAG_PRUNED) != 0
        {
            continue;
        }
        let parent = d.parent_dir;
        if parent != u32::MAX
            && parent != did
            && let Some(p) = snap.dirs.get_mut(parent as usize)
            && (p.flags & DIR_FLAG_PRUNED) == 0
        {
            p.subtree_bytes = p.subtree_bytes.saturating_add(d.subtree_bytes);
        }
    }

    let estimated_bytes = snap.estimated_bytes();
    Ok(VolumeSnapshot {
        drive_upper: drive_upper.to_owned(),
        identity,
        built_at: Instant::now(),
        used_bytes_at_build,
        usn_anchor,
        quality,
        estimated_bytes,
        payload: SnapshotPayload::Full(snap),
    })
}

fn compute_file_flags(
    reparse_tag: Option<u32>,
    is_cloud_recall: bool,
    has_data: bool,
    lossy: bool,
    dos_only: bool,
) -> u16 {
    let mut flags = 0u16;
    if let Some(tag) = reparse_tag {
        flags |= FILE_FLAG_REPARSE;
        if is_cloud_reparse_tag(tag) {
            flags |= FILE_FLAG_CLOUD_HYDRATED;
        }
    }
    if is_cloud_recall {
        flags |= FILE_FLAG_CLOUD_RECALL | FILE_FLAG_CLOUD_HYDRATED;
    }
    if !has_data {
        flags |= FILE_FLAG_MISSING_DATA;
    }
    if lossy {
        flags |= FILE_FLAG_LOSSY_NAME;
    }
    if dos_only {
        flags |= FILE_FLAG_PRIMARY_DOS_ONLY;
    }
    flags
}

#[allow(clippy::too_many_arguments)]
fn merge_full_extensions(
    exts: &[RetainedExtension],
    listed_dirs: &FastU64Map<u32>,
    listed_files: &mut FastU64Map<(u32, u64)>,
    dirs: &mut [FlatDirNode],
    dir_parent_refs: &mut [u64],
    files: &mut [FlatFileNode],
    file_parent_refs: &mut [u64],
    extra_links: &mut Vec<FlatExtraLink>,
    extra_parent_refs: &mut Vec<u64>,
    name_arena: &mut Vec<u8>,
    cloud_local_bytes: &mut FastU64Map<u64>,
    hardlink_file_refs: &mut FastU64Map<u32>,
) {
    for ext in exts {
        if let Some(&did) = listed_dirs.get(&ext.base_ref) {
            let d = &mut dirs[did as usize];
            if ext.reparse_tag.is_some() {
                d.flags |= DIR_FLAG_REPARSE;
            }
            if (d.name_len == 0 || (d.flags & DIR_FLAG_DOS_ONLY) != 0)
                && let Some((pref, name, dos_only, lossy)) = ext
                    .links
                    .iter()
                    .find(|l| !l.2)
                    .or_else(|| ext.links.first())
            {
                let off = name_arena.len() as u32;
                name_arena.extend_from_slice(name.as_bytes());
                d.name_off = off;
                d.name_len = u16::try_from(name.len()).unwrap_or(u16::MAX);
                dir_parent_refs[did as usize] = *pref;
                if *dos_only {
                    d.flags |= DIR_FLAG_DOS_ONLY;
                } else {
                    d.flags &= !DIR_FLAG_DOS_ONLY;
                }
                if *lossy {
                    d.flags |= DIR_FLAG_LOSSY_NAME;
                } else {
                    d.flags &= !DIR_FLAG_LOSSY_NAME;
                }
            }
            continue;
        }

        if let Some(&mut (file_idx, ref mut alloc_bytes)) = listed_files.get_mut(&ext.base_ref) {
            let f = &mut files[file_idx as usize];
            if let Some((s, a)) = ext.data_sizes {
                f.size_bytes = s;
                *alloc_bytes = a;
                f.flags &= !FILE_FLAG_MISSING_DATA;
            }
            if let Some(tag) = ext.reparse_tag {
                f.flags |= FILE_FLAG_REPARSE;
                if is_cloud_reparse_tag(tag) {
                    f.flags |= FILE_FLAG_CLOUD_HYDRATED;
                }
            }
            if (f.flags & (FILE_FLAG_CLOUD_RECALL | FILE_FLAG_CLOUD_HYDRATED)) != 0
                && *alloc_bytes < f.size_bytes
            {
                cloud_local_bytes.insert(u64::from(file_idx), *alloc_bytes);
            }
            for (pref, name, dos_only, lossy) in &ext.links {
                if f.name_len == 0 && file_parent_refs[file_idx as usize] == u64::MAX {
                    let off = name_arena.len() as u32;
                    name_arena.extend_from_slice(name.as_bytes());
                    f.name_off = off;
                    f.name_len = u16::try_from(name.len()).unwrap_or(u16::MAX);
                    file_parent_refs[file_idx as usize] = *pref;
                    if *lossy {
                        f.flags |= FILE_FLAG_LOSSY_NAME;
                    }
                    if *dos_only {
                        f.flags |= FILE_FLAG_PRIMARY_DOS_ONLY;
                    }
                } else {
                    f.flags |= FILE_FLAG_HAS_EXTRA_LINKS;
                    hardlink_file_refs.insert(ext.base_ref, file_idx);
                    let off = name_arena.len() as u32;
                    name_arena.extend_from_slice(name.as_bytes());
                    let mut lflags = 0u16;
                    if *lossy {
                        lflags |= LINK_FLAG_LOSSY_NAME;
                    }
                    if *dos_only {
                        lflags |= LINK_FLAG_DOS_ONLY;
                    }
                    extra_links.push(FlatExtraLink {
                        file_idx,
                        parent_dir: u32::MAX,
                        name_off: off,
                        name_len: u16::try_from(name.len()).unwrap_or(u16::MAX),
                        flags: lflags,
                    });
                    extra_parent_refs.push(*pref);
                }
            }
        }
    }
}

fn dedup_post_merge_dos_aliases(files: &mut [FlatFileNode], extra_links: &mut [FlatExtraLink]) {
    let mut by_file: FastU64Map<Vec<usize>> = fast_u64_map_with_capacity(extra_links.len() / 2);
    for (idx, lk) in extra_links.iter().enumerate() {
        by_file.entry(u64::from(lk.file_idx)).or_default().push(idx);
    }
    for (fi_u64, indices) in by_file {
        let fi = fi_u64 as usize;
        let f = &mut files[fi];
        let mut long_parents: HashSet<u32> = HashSet::new();
        if f.parent_dir != u32::MAX && (f.flags & FILE_FLAG_PRIMARY_DOS_ONLY) == 0 {
            long_parents.insert(f.parent_dir);
        }
        for &idx in &indices {
            let lk = extra_links[idx];
            if lk.parent_dir != u32::MAX && (lk.flags & LINK_FLAG_DOS_ONLY) == 0 {
                long_parents.insert(lk.parent_dir);
            }
        }
        // If primary was DOS-only and a long sibling exists in the same parent, promote the long sibling.
        if (f.flags & FILE_FLAG_PRIMARY_DOS_ONLY) != 0
            && long_parents.contains(&f.parent_dir)
            && let Some(&promote_idx) = indices.iter().find(|&&idx| {
                extra_links[idx].parent_dir == f.parent_dir
                    && (extra_links[idx].flags & LINK_FLAG_DOS_ONLY) == 0
            })
        {
            let promoted = extra_links[promote_idx];
            f.name_off = promoted.name_off;
            f.name_len = promoted.name_len;
            f.flags &= !FILE_FLAG_PRIMARY_DOS_ONLY;
            if (promoted.flags & LINK_FLAG_LOSSY_NAME) != 0 {
                f.flags |= FILE_FLAG_LOSSY_NAME;
            } else {
                f.flags &= !FILE_FLAG_LOSSY_NAME;
            }
            extra_links[promote_idx].flags |= LINK_FLAG_DROPPED_ALIAS;
        }
        for &idx in &indices {
            let lk = &mut extra_links[idx];
            if (lk.flags & LINK_FLAG_DOS_ONLY) != 0 && long_parents.contains(&lk.parent_dir) {
                lk.flags |= LINK_FLAG_DROPPED_ALIAS;
            }
        }
    }
}

/// Computes `DIR_FLAG_REACHABLE`, `depth`, `DIR_FLAG_PRUNED`, and `DIR_FLAG_IN_GIT` via iterative
/// BFS from `root_dir_id`, returning reachable directory IDs in ascending depth order.
fn compute_dir_topology(dirs: &mut [FlatDirNode], name_arena: &[u8], root_dir_id: u32) -> Vec<u32> {
    let n = dirs.len();
    let mut children: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (idx, d) in dirs.iter().enumerate() {
        let did = idx as u32;
        if did == root_dir_id {
            continue;
        }
        if d.parent_dir != u32::MAX && (d.parent_dir as usize) < n && d.parent_dir != did {
            children[d.parent_dir as usize].push(did);
        }
    }

    let mut order: Vec<u32> = Vec::with_capacity(n);
    let mut queue = std::collections::VecDeque::with_capacity(n.min(4096));
    dirs[root_dir_id as usize].flags |= DIR_FLAG_REACHABLE;
    dirs[root_dir_id as usize].depth = 0;
    queue.push_back(root_dir_id);

    while let Some(cur) = queue.pop_front() {
        order.push(cur);
        let cur_depth = dirs[cur as usize].depth;
        let cur_pruned = (dirs[cur as usize].flags & DIR_FLAG_PRUNED) != 0;
        let cur_in_git = (dirs[cur as usize].flags & DIR_FLAG_IN_GIT) != 0;
        for &child in &children[cur as usize] {
            let cd = &mut dirs[child as usize];
            if (cd.flags & DIR_FLAG_REACHABLE) != 0 {
                continue;
            }
            cd.flags |= DIR_FLAG_REACHABLE;
            cd.depth = cur_depth.saturating_add(1);
            if cur_pruned || (cd.flags & DIR_FLAG_REPARSE) != 0 {
                cd.flags |= DIR_FLAG_PRUNED;
            }
            let cname = name_arena
                .get(cd.name_off as usize..cd.name_off as usize + cd.name_len as usize)
                .and_then(|b| std::str::from_utf8(b).ok())
                .unwrap_or("");
            if cur_in_git || cname.eq_ignore_ascii_case(".git") {
                cd.flags |= DIR_FLAG_IN_GIT;
            }
            queue.push_back(child);
        }
    }
    order
}

// ============================================================================
// Streaming DirSummarySnapshot builder (6M < R <= 20M)
// ============================================================================

struct PendingTopCandidate {
    parent_ref: u64,
    name: String,
    bytes: u64,
    mtime_secs: u32,
}

#[allow(clippy::too_many_arguments)]
fn build_dir_summary_snapshot<S: ReadAt + Sync>(
    drive_upper: &str,
    identity: VolumeIdentity,
    mft: &Mft<S>,
    total_records: u64,
    used_bytes_at_build: Option<u64>,
    usn_anchor: Option<UsnAnchor>,
    filter: &SensitivePathFilter,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<VolumeSnapshot, MftFallbackReason> {
    let est_dirs = ((total_records as usize) / 7).clamp(64, 3_000_000);
    let mut dirs: Vec<FlatDirNode> = Vec::with_capacity(est_dirs);
    let mut dir_parent_refs: Vec<u64> = Vec::with_capacity(est_dirs);
    let mut name_arena: Vec<u8> = Vec::with_capacity(est_dirs * 20);
    let mut ref_to_dir: FastU64Map<u32> = fast_u64_map_with_capacity(est_dirs);
    let mut direct_bytes: FastU64Map<u64> = fast_u64_map_with_capacity(est_dirs);
    let mut extensions: HashMap<String, (u64, u64)> = HashMap::with_capacity(1024);
    let mut ext_overflow = false;
    let mut file_count = 0usize;

    let now_u32 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as u32;
    let stale_cutoff = now_u32.saturating_sub(STALE_AGE_SECS as u32);
    let mut top_candidates: Vec<PendingTopCandidate> = Vec::with_capacity(TOP_LIMIT * 4);
    let mut stale_candidates: Vec<PendingTopCandidate> = Vec::with_capacity(TOP_LIMIT * 4);
    let mut top_min_bytes = 0u64;
    let mut stale_min_bytes = STALE_MIN_BYTES;

    let mut quality = SnapshotQuality {
        total_records,
        ..Default::default()
    };

    let threads = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .min(MAX_MFT_THREADS);
    let cancel_flag = AtomicBool::new(false);
    let done_signal = (std::sync::Mutex::new(false), std::sync::Condvar::new());

    let summary = std::thread::scope(|scope| {
        let cf = &cancel_flag;
        let ds = &done_signal;
        let watcher = scope.spawn(move || {
            let (lock, cv) = ds;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*done {
                if cancel.is_cancelled() || Instant::now() >= deadline {
                    cf.store(true, Ordering::Release);
                    break;
                }
                let (guard, _) = cv
                    .wait_timeout(done, Duration::from_millis(20))
                    .unwrap_or_else(|e| e.into_inner());
                done = guard;
            }
        });

        let scan = Scan::new(mft)
            .threads(threads)
            .chunk_bytes(SCAN_CHUNK_BYTES)
            .window(SCAN_WINDOW)
            .cancel(&cancel_flag)
            .ordered(false);

        let res = scan.run(&StreamProjection, |_chunk, out| {
            if cancel.is_cancelled() || Instant::now() >= deadline {
                cf.store(true, Ordering::Release);
                return ControlFlow::Break(());
            }
            quality.attr_parse_errors = quality.attr_parse_errors.saturating_add(out.attr_errors);

            for rec in &out.records {
                let l_start = rec.link_start as usize;
                let l_end = l_start + rec.link_count as usize;
                let rlinks = &out.links[l_start..l_end];
                if rec.is_dir {
                    let chosen = rlinks
                        .iter()
                        .find(|l| !l.dos_only)
                        .or_else(|| rlinks.first());
                    let (parent_ref, name_off, name_len, mut dflags) = if let Some(lk) = chosen {
                        let s = out
                            .names
                            .get(lk.name_off as usize..lk.name_off as usize + lk.name_len as usize)
                            .unwrap_or("");
                        let off = name_arena.len() as u32;
                        name_arena.extend_from_slice(s.as_bytes());
                        let mut fl = 0u16;
                        if lk.lossy {
                            fl |= DIR_FLAG_LOSSY_NAME;
                        }
                        if lk.dos_only {
                            fl |= DIR_FLAG_DOS_ONLY;
                        }
                        (
                            lk.parent_ref,
                            off,
                            u16::try_from(s.len()).unwrap_or(u16::MAX),
                            fl,
                        )
                    } else {
                        (0u64, 0u32, 0u16, 0u16)
                    };
                    if rec.reparse_tag.is_some() || rec.is_cloud_recall {
                        dflags |= DIR_FLAG_REPARSE;
                    }
                    let did = dirs.len() as u32;
                    dirs.push(FlatDirNode {
                        file_ref: rec.file_ref,
                        subtree_bytes: 0,
                        parent_dir: u32::MAX,
                        name_off,
                        name_len,
                        depth: 0,
                        flags: dflags,
                        _pad: 0,
                    });
                    dir_parent_refs.push(parent_ref);
                    ref_to_dir.insert(rec.file_ref, did);
                } else {
                    let Some(first) = rlinks.first() else {
                        continue;
                    };
                    let bytes = if rec.is_cloud_recall {
                        rec.size_bytes.min(rec.allocated_bytes)
                    } else if let Some(tag) = rec.reparse_tag {
                        if is_cloud_reparse_tag(tag) {
                            rec.size_bytes.min(rec.allocated_bytes)
                        } else {
                            continue;
                        }
                    } else {
                        if !rec.has_data {
                            quality.missing_data_count += 1;
                        }
                        rec.size_bytes
                    };
                    file_count += 1;
                    *direct_bytes.entry(first.parent_ref).or_insert(0) += bytes;
                    let name = out
                        .names
                        .get(
                            first.name_off as usize
                                ..first.name_off as usize + first.name_len as usize,
                        )
                        .unwrap_or("");
                    let ext = ext_key(name);
                    if extensions.contains_key(&ext) || extensions.len() < MAX_EXTENSION_KEYS {
                        let agg = extensions.entry(ext).or_default();
                        agg.0 = agg.0.saturating_add(bytes);
                        agg.1 = agg.1.saturating_add(1);
                    } else {
                        ext_overflow = true;
                    }
                    if bytes >= top_min_bytes {
                        top_candidates.push(PendingTopCandidate {
                            parent_ref: first.parent_ref,
                            name: name.to_owned(),
                            bytes,
                            mtime_secs: rec.mtime_secs,
                        });
                        if top_candidates.len() >= TOP_LIMIT * 4 {
                            top_candidates.sort_unstable_by_key(|a| std::cmp::Reverse(a.bytes));
                            top_candidates.truncate(TOP_LIMIT * 2);
                            top_min_bytes =
                                top_candidates.get(TOP_LIMIT * 2 - 1).map_or(0, |c| c.bytes);
                        }
                    }
                    if bytes >= stale_min_bytes
                        && rec.mtime_secs > 0
                        && rec.mtime_secs <= stale_cutoff
                    {
                        stale_candidates.push(PendingTopCandidate {
                            parent_ref: first.parent_ref,
                            name: name.to_owned(),
                            bytes,
                            mtime_secs: rec.mtime_secs,
                        });
                        if stale_candidates.len() >= TOP_LIMIT * 4 {
                            stale_candidates.sort_unstable_by_key(|a| std::cmp::Reverse(a.bytes));
                            stale_candidates.truncate(TOP_LIMIT * 2);
                            stale_min_bytes = stale_candidates
                                .get(TOP_LIMIT * 2 - 1)
                                .map_or(STALE_MIN_BYTES, |c| c.bytes)
                                .max(STALE_MIN_BYTES);
                        }
                    }
                }
            }

            ControlFlow::Continue(())
        });

        {
            let (lock, cv) = &done_signal;
            if let Ok(mut done) = lock.lock() {
                *done = true;
                cv.notify_all();
            }
        }
        let _ = watcher.join();
        res
    })
    .map_err(|e| {
        if cancel.is_cancelled() || Instant::now() >= deadline {
            MftFallbackReason::TimedOut
        } else {
            MftFallbackReason::CorruptMft(format!("$MFT 目录快照扫描中断：{e:?}"))
        }
    })?;

    if cancel.is_cancelled() || Instant::now() >= deadline || summary.stopped {
        return Err(MftFallbackReason::TimedOut);
    }

    quality.corrupt_records = summary
        .unreadable
        .saturating_add(summary.unmapped)
        .saturating_add(summary.damaged);
    if quality.corrupt_records > 0
        && (quality.corrupt_records as f64 / total_records as f64) > MAX_CORRUPT_RATIO
    {
        return Err(MftFallbackReason::CorruptMft(format!(
            "损坏记录 {} / {} 超过 1% 阈值",
            quality.corrupt_records, total_records
        )));
    }

    let root_dir_id = dirs
        .iter()
        .position(|d| (d.file_ref & 0x0000_FFFF_FFFF_FFFF) == records::ROOT)
        .ok_or_else(|| MftFallbackReason::CorruptMft("缺少根目录记录（record 5）".into()))?
        as u32;

    for (idx, &pref) in dir_parent_refs.iter().enumerate() {
        if idx as u32 == root_dir_id {
            dirs[idx].parent_dir = root_dir_id;
        } else if let Some(&pdir) = ref_to_dir.get(&pref) {
            dirs[idx].parent_dir = pdir;
        } else {
            quality.orphan_count += 1;
        }
    }
    drop(dir_parent_refs);

    let by_depth = compute_dir_topology(&mut dirs, &name_arena, root_dir_id);

    for (pref, bytes) in direct_bytes {
        if let Some(&did) = ref_to_dir.get(&pref) {
            let d = &mut dirs[did as usize];
            if (d.flags & DIR_FLAG_REACHABLE) != 0 && (d.flags & DIR_FLAG_PRUNED) == 0 {
                d.subtree_bytes = d.subtree_bytes.saturating_add(bytes);
            }
        }
    }

    for &did in by_depth.iter().rev() {
        let d = dirs[did as usize];
        if did == root_dir_id
            || (d.flags & DIR_FLAG_REACHABLE) == 0
            || (d.flags & DIR_FLAG_PRUNED) != 0
        {
            continue;
        }
        let parent = d.parent_dir;
        if parent != u32::MAX
            && parent != did
            && let Some(p) = dirs.get_mut(parent as usize)
            && (p.flags & DIR_FLAG_PRUNED) == 0
        {
            p.subtree_bytes = p.subtree_bytes.saturating_add(d.subtree_bytes);
        }
    }

    let total_bytes = dirs[root_dir_id as usize].subtree_bytes;
    let mut summary_snap = DirSummarySnapshot {
        root_dir_id,
        dirs,
        name_arena,
        ref_to_dir,
        file_count,
        total_bytes,
        top_dirs: Vec::new(),
        top_files: Vec::new(),
        stale: Vec::new(),
        extensions,
        ext_overflow,
    };

    let mut top_dirs_heap = TopN::new(TOP_LIMIT);
    for did in 0..summary_snap.dirs.len() {
        let d = summary_snap.dirs[did];
        if did as u32 == root_dir_id
            || (d.flags & DIR_FLAG_REACHABLE) == 0
            || (d.flags & DIR_FLAG_PRUNED) != 0
        {
            continue;
        }
        if top_dirs_heap.would_accept(d.subtree_bytes)
            && let Some(rel) = summary_snap.dir_rel_path(did, '\\')
            && !rel.is_empty()
            && !filter.is_sensitive_mft_dir(drive_upper, &rel)
        {
            top_dirs_heap.add(Ranked {
                bytes: d.subtree_bytes,
                path: format!("{drive_upper}\\{rel}"),
                modified: None,
            });
        }
    }
    summary_snap.top_dirs = top_dirs_heap.sorted();

    let mut top_files_heap = TopN::new(TOP_LIMIT);
    for c in top_candidates {
        if let Some(&did) = summary_snap.ref_to_dir.get(&c.parent_ref)
            && (summary_snap.dirs[did as usize].flags & DIR_FLAG_PRUNED) == 0
            && let Some(rel) = summary_snap.dir_rel_path(did as usize, '\\')
            && !filter.is_sensitive_mft_entry(drive_upper, &rel, &c.name)
        {
            let full = if rel.is_empty() {
                format!("{drive_upper}\\{}", c.name)
            } else {
                format!("{drive_upper}\\{rel}\\{}", c.name)
            };
            top_files_heap.add(Ranked {
                bytes: c.bytes,
                path: full,
                modified: format_modified_utc(i64::from(c.mtime_secs)),
            });
        }
    }
    summary_snap.top_files = top_files_heap.sorted();

    let mut stale_heap = TopN::new(TOP_LIMIT);
    for c in stale_candidates {
        if let Some(&did) = summary_snap.ref_to_dir.get(&c.parent_ref)
            && (summary_snap.dirs[did as usize].flags & DIR_FLAG_PRUNED) == 0
            && let Some(rel) = summary_snap.dir_rel_path(did as usize, '\\')
            && !filter.is_sensitive_mft_entry(drive_upper, &rel, &c.name)
        {
            let full = if rel.is_empty() {
                format!("{drive_upper}\\{}", c.name)
            } else {
                format!("{drive_upper}\\{rel}\\{}", c.name)
            };
            stale_heap.add(Ranked {
                bytes: c.bytes,
                path: full,
                modified: format_modified_utc(i64::from(c.mtime_secs)),
            });
        }
    }
    summary_snap.stale = stale_heap.sorted();

    let estimated_bytes = summary_snap.estimated_bytes();
    Ok(VolumeSnapshot {
        drive_upper: drive_upper.to_owned(),
        identity,
        built_at: Instant::now(),
        used_bytes_at_build,
        usn_anchor,
        quality,
        estimated_bytes,
        payload: SnapshotPayload::DirSummary(summary_snap),
    })
}
